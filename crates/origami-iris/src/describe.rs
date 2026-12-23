//! The machines iris runs, in the product's neutral form.
//!
//! iris lists no machines in a form we can read, so this is authored here from
//! its profile names and bank rules (`MachineProfile` and `bank_sizes` in its
//! `config.rs`).

use crate::ENGINE;
use origami_machine::Description;
use serde::Deserialize;
use serde_json::json;

/// What the iris adapter needs of a configuration: the value of `engine.iris`.
#[derive(Clone, Debug, Deserialize)]
pub struct Data {
    /// iris's `[machine] profile`.
    pub profile: String,
    /// iris's `[machine] cpu`.
    pub cpu: String,
    /// The RAM bank sizes in MiB iris accepts, ascending.
    pub bank_sizes: Vec<u32>,
    /// How many banks the machine fills.
    pub banks: usize,
    /// The serial channel that is the PROM console: `a` or `b`.
    pub console: String,
    /// The graphics board iris is told to fit, for a machine whose board is
    /// not the default Newport.
    #[serde(default)]
    pub board: Option<String>,
    /// Whether the clock chip's record is one QEMU reads too.
    #[cfg(any(test, feature = "runner"))]
    #[serde(default)]
    pub shares_clock: bool,
}

pub fn data(build: &origami_machine::Build) -> origami_engine::Result<Data> {
    let value = build
        .engine
        .get(ENGINE)
        .ok_or_else(|| format!("{} has no data for iris", build.id))?;
    Ok(serde_json::from_value(value.clone())?)
}

/// Fill `banks` from bank 0, largest size first, with `mib` in all; None if
/// the sizes cannot make it.
pub fn banks_for(mib: u32, sizes: &[u32], banks: usize) -> Option<Vec<u32>> {
    let mut left = mib;
    let mut out = Vec::new();
    for _ in 0..banks {
        let Some(&size) = sizes.iter().rev().find(|&&size| size <= left) else {
            break;
        };
        out.push(size);
        left -= size;
    }
    (left == 0 && !out.is_empty()).then_some(out)
}

/// The memory totals a machine accepts, from the sizes iris takes.
fn accepted(candidates: &[u32], sizes: &[u32], banks: usize) -> Vec<u32> {
    candidates
        .iter()
        .copied()
        .filter(|&mib| banks_for(mib, sizes, banks).is_some())
        .collect()
}

/// What iris can build.
pub fn description() -> Description {
    let sizes = [8, 16, 32, 64, 128];
    let gio = |name: &str, profile: &str, store: serde_json::Value| {
        json!({
            "name": name,
            "populations": [[1]],
            "processors": [{
                "id": "r4400-150mhz",
                "default": true,
                "cpu-type": "R4400",
                "clock-hz": 150_000_000u64,
                "cache-mib": 1,
                "memory": {
                    "accepted-mib": accepted(&[32, 64, 128, 256], &sizes, 2),
                    "default-mib": 128,
                },
            }],
            "stores": [store],
            "hostid-source": "address",
            "scsi-buses": [{"bus": "scsi.0", "targets": [1, 2, 3, 4, 5, 6, 7]}],
            "serial-lines": [
                {"kind": "console", "node": 0, "chardev": "tty1", "serial": 0},
                {"kind": "second-port", "node": 0, "chardev": "tty2", "serial": 1},
            ],
            "networks": [{"kind": "seeq8003-ethernet", "interface": "ec0", "default": true, "mac": {"derived": true}}],
            "engine": {ENGINE: {
                "profile": profile,
                "cpu": "r4400",
                "bank_sizes": sizes,
                "banks": 2,
                "console": "b",
                "display": true,
            }},
        })
    };
    let octane_sizes = [64, 128, 256, 512];
    let octane2 = json!({
        "name": "octane2",
        "populations": [[1]],
        "processors": [{
            "id": "r10000-195mhz",
            "default": true,
            "cpu-type": "R10000",
            "clock-hz": 195_000_000u64,
            "cache-mib": 1,
            "memory": {
                "accepted-mib": accepted(&[128, 256, 512, 1024], &octane_sizes, 2),
                "default-mib": 256,
            },
        }],
        "stores": [{"name": "nvram0", "size": crate::nvram::OCTANE_SIZE, "initial": "zero"}],
        "hostid-source": "address",
        "scsi-buses": [{"bus": "scsi.0", "targets": [1, 2, 3, 4, 5, 6, 7]}],
        "serial-lines": [
            {"kind": "console", "node": 0, "chardev": "ioc3_a", "serial": 0},
            {"kind": "second-port", "node": 0, "chardev": "ioc3_b", "serial": 1},
        ],
        "networks": [{"kind": "ioc3-ethernet", "interface": "ef0", "default": true, "mac": {"derived": true}}],
        "engine": {ENGINE: {
            "profile": "octane_ip30",
            "cpu": "r10000_195",
            "bank_sizes": octane_sizes,
            "banks": 2,
            "console": "a",
            "display": true,
            "board": "v12",
            "shares_clock": true,
        }},
    });
    let indy = gio(
        "indy",
        "indy_ip24",
        json!({"name": "nvram", "size": crate::nvram::SIZE, "initial": "indy-nvram"}),
    );
    let indigo2 = gio(
        "indigo2",
        "indigo2_ip22",
        json!({"name": "nveeprom", "size": 256, "initial": "indigo2-eeprom"}),
    );
    let machine = |topology: serde_json::Value| {
        let name = topology["name"].clone();
        json!({"name": name, "default-topology": name, "topologies": [topology]})
    };
    let machines = [indy, indigo2, octane2].map(machine);
    Description::read(
        ENGINE,
        json!({"schema": {"major": 4, "minor": 0}, "machines": machines}),
    )
    .expect("the iris description is well formed")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banks_fill_largest_first_and_refuse_what_they_cannot_make() {
        let sizes = [8, 16, 32, 64, 128];
        assert_eq!(banks_for(256, &sizes, 2), Some(vec![128, 128]));
        assert_eq!(banks_for(192, &sizes, 2), Some(vec![128, 64]));
        assert_eq!(banks_for(32, &sizes, 2), Some(vec![32]));
        assert_eq!(banks_for(384, &sizes, 2), None);
        assert_eq!(banks_for(4, &sizes, 2), None);
    }

    #[test]
    fn every_machine_names_its_iris_data_and_has_a_display() {
        for build in description().configurations() {
            assert_eq!(build.engine[ENGINE]["display"], true, "{}", build.id);
            let data = data(&build).unwrap();
            assert!(build.memory.accepted.contains(&build.memory.default));
            for &mib in &build.memory.accepted {
                assert!(banks_for(mib, &data.bank_sizes, data.banks).is_some());
            }
        }
    }

    #[test]
    fn the_indy_and_indigo2_install_nothing_after_6_5_22() {
        use origami_machine::install::releases_for;
        for build in description().configurations() {
            let names: Vec<_> = releases_for(&build).iter().map(|r| r.name).collect();
            if build.product == "octane2" {
                assert_eq!(names, ["6.5.30", "6.5.22"]);
            } else {
                assert_eq!(names, ["6.5.22", "6.2", "5.3"], "{}", build.id);
            }
        }
    }

    #[test]
    fn every_machine_has_a_plain_label() {
        let labels: Vec<_> = description()
            .configurations()
            .iter()
            .map(origami_machine::listing::build_label)
            .collect();
        assert_eq!(labels, ["Indy, 1 CPU", "Indigo2, 1 CPU", "Octane2, 1 CPU"]);
    }
}
