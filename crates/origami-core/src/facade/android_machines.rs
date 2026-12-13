use super::error::{CoreError, CoreResult, ErrorFix, ErrorKind};
use super::not_enough_memory;
use super::{AndroidError, OfferingSummary};
use origami_machine::profiles::{AndroidOffering, ANDROID_OFFERINGS};

#[cfg(test)]
pub const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;
const RUNNER_OVERHEAD: u64 = 300 * MIB;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AndroidHostMemory {
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub low_memory: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AndroidMemoryAdmission {
    pub memory_per_node_mib: u32,
    pub allowed: bool,
    pub budget_bytes: u64,
    pub required_bytes: u64,
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AndroidOfferingSummary {
    pub offering: OfferingSummary,
    pub memory: Vec<AndroidMemoryAdmission>,
}

pub fn is_supported(engine: &str, offering: &str) -> bool {
    ANDROID_OFFERINGS
        .iter()
        .any(|approved| approved.engine == engine && approved.offering == offering)
}

/// Whether a machine of `engine` needs a PROM image the person supplies;
/// QEMU finds its own firmware.
pub fn requires_local_prom(engine: &str) -> bool {
    engine == "iris"
}

pub fn unsupported_problem() -> &'static str {
    AndroidError::ThisMachineIsntSupportedOnAndroid.text()
}

pub fn is_supported_machine(engine: &str, product: &str, topology: Option<&str>) -> bool {
    ANDROID_OFFERINGS.iter().any(|approved| {
        approved.engine == engine
            && approved.product == product
            && topology.is_none_or(|topology| approved.topology == topology)
    })
}

pub fn filter_supported(
    offerings: &[OfferingSummary],
    allowed: &[AndroidOffering],
) -> Vec<OfferingSummary> {
    offerings
        .iter()
        .filter(|offering| {
            allowed
                .iter()
                .any(|a| a.engine == offering.engine && a.offering == offering.id)
        })
        .cloned()
        .collect()
}

pub fn android_memory_budget(memory: AndroidHostMemory) -> u64 {
    if memory.low_memory || memory.total_bytes == 0 {
        return 0;
    }
    memory.available_bytes.min(memory.total_bytes / 2)
}

pub fn admit_memory(
    memory: AndroidHostMemory,
    nodes: u32,
    memory_per_node_mib: u32,
) -> AndroidMemoryAdmission {
    let required_bytes = u64::from(nodes)
        .saturating_mul(u64::from(memory_per_node_mib))
        .saturating_mul(MIB)
        .saturating_add(RUNNER_OVERHEAD);
    let budget_bytes = android_memory_budget(memory);
    let allowed = required_bytes <= budget_bytes;
    AndroidMemoryAdmission {
        memory_per_node_mib,
        allowed,
        budget_bytes,
        required_bytes,
        problem: (!allowed).then(|| {
            AndroidError::NeedsMoreMemoryThanThisDeviceHas
                .text()
                .to_owned()
        }),
    }
}

pub fn require_memory(
    memory: Option<AndroidHostMemory>,
    name: &str,
    nodes: u32,
    memory_per_node_mib: u32,
) -> CoreResult<()> {
    let Some(memory) = memory else {
        return Err(CoreError::new(
            ErrorKind::Invalid,
            AndroidError::OrigamiCouldntCheckTheMemoryAvailable.text(),
        ));
    };
    let admission = admit_memory(memory, nodes, memory_per_node_mib);
    if admission.allowed {
        return Ok(());
    }
    let message = not_enough_memory(name);
    Err(CoreError::new(ErrorKind::Invalid, message).with_fix(ErrorFix::OpenSettings))
}

pub fn validate_create(
    engine: &str,
    offering: &str,
    memory: Option<AndroidHostMemory>,
    name: &str,
    nodes: u32,
    memory_per_node_mib: u32,
) -> CoreResult<()> {
    if !is_supported(engine, offering) {
        return Err(CoreError::new(
            ErrorKind::Unsupported,
            unsupported_problem(),
        ));
    }
    require_memory(memory, name, nodes, memory_per_node_mib)
}

pub fn memory_admission(
    memory: Option<AndroidHostMemory>,
    nodes: u32,
    memory_per_node_mib: u32,
) -> AndroidMemoryAdmission {
    memory.map_or_else(
        || AndroidMemoryAdmission {
            memory_per_node_mib,
            allowed: false,
            budget_bytes: 0,
            required_bytes: u64::from(nodes)
                .saturating_mul(u64::from(memory_per_node_mib))
                .saturating_mul(MIB)
                .saturating_add(RUNNER_OVERHEAD),
            problem: Some(
                AndroidError::OrigamiCouldntCheckTheMemoryAvailable
                    .text()
                    .to_owned(),
            ),
        },
        |memory| admit_memory(memory, nodes, memory_per_node_mib),
    )
}

pub fn unsupported_admission(nodes: u32, memory_per_node_mib: u32) -> AndroidMemoryAdmission {
    AndroidMemoryAdmission {
        memory_per_node_mib,
        allowed: false,
        budget_bytes: 0,
        required_bytes: u64::from(nodes)
            .saturating_mul(u64::from(memory_per_node_mib))
            .saturating_mul(MIB)
            .saturating_add(RUNNER_OVERHEAD),
        problem: Some(unsupported_problem().to_owned()),
    }
}

pub fn android_offerings(
    offerings: &[OfferingSummary],
    memory: Option<AndroidHostMemory>,
) -> Vec<AndroidOfferingSummary> {
    android_offerings_inner(filter_supported(offerings, ANDROID_OFFERINGS), memory)
}

#[cfg(any(test, feature = "fake"))]
pub fn android_test_offerings(
    offerings: &[OfferingSummary],
    memory: AndroidHostMemory,
) -> Vec<AndroidOfferingSummary> {
    android_offerings_inner(offerings.to_vec(), Some(memory))
}

fn android_offerings_inner(
    offerings: Vec<OfferingSummary>,
    memory: Option<AndroidHostMemory>,
) -> Vec<AndroidOfferingSummary> {
    offerings
        .into_iter()
        .map(|offering| {
            let memory = offering
                .memory_accepted_mib
                .iter()
                .map(|&mib| memory_admission(memory, offering.nodes, mib))
                .collect();
            AndroidOfferingSummary { offering, memory }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::OfferingSummary;

    fn offering(id: &str, engine: &str, product: &str, accepted: &[u32]) -> OfferingSummary {
        OfferingSummary {
            id: id.into(),
            label: product.into(),
            engine: engine.into(),
            product: product.into(),
            topology: product.into(),
            topology_name: product.into(),
            has_display: true,
            runs_irix: true,
            nodes: 1,
            cpus: 1,
            memory_default_mib: accepted[0],
            memory_accepted_mib: accepted.to_vec(),
            firmware: crate::facade::FirmwareSource::Bundled,
            memory_choices: vec![],
        }
    }

    #[test]
    fn android_picker_keeps_only_the_two_v1_engine_offering_pairs() {
        let mut indy = offering("indy.1", "iris", "indy", &[32, 64, 128, 256]);
        indy.memory_default_mib = 128;
        let mut octane = offering("octane2.1", "qemu", "octane2", &[64, 128, 256]);
        octane.memory_default_mib = 256;
        let offerings = vec![
            indy,
            octane,
            offering("octane2.1.iris", "iris", "octane2", &[128, 256]),
            offering("indy.2", "iris", "indy", &[128, 256]),
            offering("o2.1", "qemu", "o2", &[256, 512, 1024]),
            offering("indy.1", "qemu", "indy", &[128]),
        ];

        let picked = android_offerings(&offerings, Some(AndroidHostMemory::default()));

        assert_eq!(
            picked
                .iter()
                .map(|entry| (entry.offering.engine.as_str(), entry.offering.id.as_str()))
                .collect::<Vec<_>>(),
            [("iris", "indy.1"), ("qemu", "octane2.1")],
        );
        assert_eq!(
            picked[0]
                .memory
                .iter()
                .map(|m| m.memory_per_node_mib)
                .collect::<Vec<_>>(),
            [32, 64, 128, 256]
        );
        assert_eq!(
            picked[1]
                .memory
                .iter()
                .map(|m| m.memory_per_node_mib)
                .collect::<Vec<_>>(),
            [64, 128, 256]
        );
    }

    #[test]
    fn explicit_fake_diagnostic_catalogue_is_not_filtered_or_memory_gated() {
        let offerings = vec![offering("fake.1", "fake", "fake", &[64, 128])];
        let diagnostics = android_test_offerings(
            &offerings,
            AndroidHostMemory {
                total_bytes: u64::MAX,
                available_bytes: u64::MAX,
                low_memory: false,
            },
        );
        assert_eq!(diagnostics.len(), 1);
        assert!(diagnostics[0].memory.iter().all(|option| option.allowed));
    }

    #[test]
    fn memory_budget_uses_available_memory_and_caps_it_at_half_of_ram() {
        let memory = AndroidHostMemory {
            total_bytes: 8 * GIB,
            available_bytes: 6 * GIB,
            low_memory: false,
        };
        assert_eq!(android_memory_budget(memory), 4 * GIB);

        let pressured = AndroidHostMemory {
            available_bytes: 3 * GIB,
            ..memory
        };
        assert_eq!(android_memory_budget(pressured), 3 * GIB);
    }

    #[test]
    fn admission_counts_nodes_and_runner_overhead_at_the_boundary() {
        let memory = AndroidHostMemory {
            total_bytes: 8 * GIB,
            available_bytes: 8 * GIB,
            low_memory: false,
        };

        assert!(admit_memory(memory, 1, 3796).allowed);
        assert!(!admit_memory(memory, 1, 3797).allowed);
        assert!(!admit_memory(memory, 2, 1900).allowed);
    }

    #[test]
    fn active_low_memory_pressure_disables_choices_with_the_core_reason() {
        let memory = AndroidHostMemory {
            total_bytes: 16 * GIB,
            available_bytes: 8 * GIB,
            low_memory: true,
        };

        let admission = admit_memory(memory, 1, 128);

        assert!(!admission.allowed);
        assert_eq!(
            admission.problem.as_deref(),
            Some("Needs more memory than this device has")
        );
    }

    #[test]
    fn create_admission_rejects_unlisted_products_and_over_budget_memory() {
        let memory = AndroidHostMemory {
            total_bytes: 8 * GIB,
            available_bytes: 8 * GIB,
            low_memory: false,
        };
        assert!(validate_create("qemu", "octane2.1", Some(memory), "Octane2", 1, 256).is_ok());
        assert!(validate_create("qemu", "o2.1", Some(memory), "O2", 1, 64).is_err());
        assert!(validate_create("qemu", "octane2.1", Some(memory), "Octane2", 1, 4096).is_err());
    }

    #[test]
    fn only_iris_needs_a_prom_from_the_person() {
        assert!(requires_local_prom("iris"));
        assert!(!requires_local_prom("qemu"));
    }

    #[test]
    fn imported_machine_start_requires_an_allowlisted_engine_product_and_topology() {
        assert!(is_supported_machine("iris", "indy", Some("indy")));
        assert!(is_supported_machine("qemu", "octane2", Some("octane2")));
        assert!(!is_supported_machine("qemu", "o2", Some("o2")));
        assert!(!is_supported_machine("iris", "octane2", Some("octane2")));
        assert!(!is_supported_machine(
            "qemu",
            "octane2",
            Some("octane2-vpro")
        ));
        assert!(is_supported_machine("qemu", "octane2", None));
    }

    #[test]
    fn full_qemu_release_6_keeps_only_supported_offerings_and_memory_values() {
        use std::io::Read;

        let compressed = include_bytes!("../../tests/fixtures/qemu-sgi-machines-release-6.json.gz");
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(compressed.as_slice())
            .take(12 * 1024 * 1024 + 1)
            .read_to_end(&mut decoded)
            .unwrap();
        assert!(
            decoded.len() <= 12 * 1024 * 1024,
            "catalogue exceeds its 12 MiB test bound"
        );
        let catalogue: origami_engine::Catalogue = serde_json::from_slice(&decoded).unwrap();
        assert_eq!(catalogue.version, 3);
        assert_eq!(catalogue.offerings.len(), 178);
        assert_eq!(
            catalogue
                .offerings
                .iter()
                .filter(|o| o.id == "octane2.1")
                .count(),
            1
        );
        let octane = catalogue
            .offerings
            .iter()
            .find(|offering| offering.id == "octane2.1")
            .unwrap();
        let accepted = octane.memory.accepted.clone();
        let mut summaries: Vec<_> = catalogue
            .offerings
            .iter()
            .map(|offering| OfferingSummary {
                id: offering.id.clone(),
                label: offering.product.clone(),
                engine: "qemu".into(),
                product: offering.product.clone(),
                topology: offering.topology.clone(),
                topology_name: offering.topology.clone(),
                has_display: true,
                runs_irix: true,
                nodes: offering.nodes,
                cpus: offering.cpus,
                memory_default_mib: offering.memory.default,
                memory_accepted_mib: offering.memory.accepted.clone(),
                firmware: crate::facade::FirmwareSource::Bundled,
                memory_choices: vec![],
            })
            .collect();
        summaries.push(offering("indy.1", "iris", "indy", &[32, 64, 128, 256]));
        let allowed = android_offerings(
            &summaries,
            Some(AndroidHostMemory {
                total_bytes: 32 * GIB,
                available_bytes: 32 * GIB,
                low_memory: false,
            }),
        );

        assert_eq!(
            allowed
                .iter()
                .map(|entry| (entry.offering.engine.as_str(), entry.offering.id.as_str()))
                .collect::<Vec<_>>(),
            [("qemu", "octane2.1"), ("iris", "indy.1")],
        );
        assert_eq!(
            allowed[0]
                .memory
                .iter()
                .map(|m| m.memory_per_node_mib)
                .collect::<Vec<_>>(),
            accepted,
        );
        assert_eq!(
            allowed[1]
                .memory
                .iter()
                .map(|m| m.memory_per_node_mib)
                .collect::<Vec<_>>(),
            [32, 64, 128, 256],
        );
        let pressured = android_offerings(
            &summaries,
            Some(AndroidHostMemory {
                total_bytes: 32 * GIB,
                available_bytes: 32 * GIB,
                low_memory: true,
            }),
        );
        assert_eq!(pressured.len(), 2);
        assert_eq!(pressured[0].memory.len(), accepted.len());
        assert_eq!(pressured[1].memory.len(), 4);
        assert!(pressured
            .iter()
            .flat_map(|entry| &entry.memory)
            .all(|option| !option.allowed
                && option.problem.as_deref() == Some("Needs more memory than this device has")));
    }
}
