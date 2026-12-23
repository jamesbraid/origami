//! Reads the version-3 `query-sgi-machines` reply, which lists every machine
//! whole. Delete this module once no supported QEMU answers so.

use crate::describe::LaunchData;
use crate::ENGINE;
use origami_machine::{Build, Description, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const VERSION: u64 = 3;

/// Whether `reply` is in this form, or an older one: schema 4 has no `version`.
pub(crate) fn is_v3(reply: &Value) -> bool {
    reply["version"] == VERSION
}

/// What a version-3 launch needs spelled out, kept as the topology's engine
/// data.
#[derive(Deserialize, Serialize)]
struct Quirks {
    /// QEMU's own `-M` value for each population and processor.
    machine_options: BTreeMap<String, String>,
    debug_leds_off: bool,
    /// The options that go with an image given as a machine property.
    image_geometry: String,
}

fn quirk_key(population: &[u32], processor: &str) -> String {
    format!("{population:?} {processor}")
}

pub(crate) fn read(reply: &Value) -> Result<Description> {
    let mut groups: Vec<(&str, Vec<&Value>)> = vec![];
    for record in list(reply, "offerings") {
        let name = text(record, "topology")?;
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, records)) => records.push(record),
            None => groups.push((name, vec![record])),
        }
    }
    let topologies = groups
        .into_iter()
        .map(|(name, records)| {
            let listed = list(reply, "topologies").iter().find(|t| t["name"] == name);
            topology(name, listed.unwrap_or(&Value::Null), &records)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(serde_json::from_value(json!({
        "engine": ENGINE,
        "topologies": topologies,
        "properties": list(reply, "setting-definitions"),
    }))?)
}

fn list<'a>(record: &'a Value, key: &str) -> &'a [Value] {
    record[key].as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(record: &'a Value, key: &str) -> Result<&'a str> {
    record[key]
        .as_str()
        .ok_or_else(|| format!("a machine in the version-3 list has no {key}").into())
}

fn topology(name: &str, listed: &Value, records: &[&Value]) -> Result<Value> {
    let first = records[0];
    let mut populations: Vec<&Value> = vec![];
    let mut machine_options = BTreeMap::new();
    for record in records {
        let population = &record["cpus-per-node"];
        if !populations.contains(&population) {
            populations.push(population);
        }
        let counts: Vec<u32> = serde_json::from_value(population.clone())?;
        machine_options.insert(
            quirk_key(&counts, text(&record["processor"], "id")?),
            text(record, "machine-options")?.to_string(),
        );
    }
    let image_size = &first["firmware"]["size"];
    let as_property = first["launch-recipe"] == "ip32";
    let mut firmware: Vec<Value> = list(first, "init-inputs")
        .iter()
        .map(|input| {
            let mut input = input.clone();
            if as_property && input["name"] == "boot-prom" {
                input["property"] = "rom-image".into();
            }
            input
        })
        .collect();
    // A PROM no store is made from is listed only as the image to start with.
    if firmware.is_empty() && !first["firmware"].is_null() {
        let kind = &first["firmware"]["kind"];
        firmware.push(json!({
            "name": "boot-prom", "kind": kind, "required": true, "size": image_size,
        }));
    }
    let quirks = Quirks {
        machine_options,
        debug_leds_off: first["needs-debug-leds-off"] == true,
        image_geometry: format!(",rom-size={image_size},rom-offset=0,rom-pad-byte=255"),
    };
    let machine = text(first, "machine-options")?.split(',').next();
    let mut topology = json!({
        "name": name,
        "machine": machine,
        "target": first["target"].as_str().unwrap_or(crate::describe::DEFAULT_ARCH),
        "default": listed["machine-default"] == true,
        "populations": populations,
        "processors": processors(listed, records, &populations)?,
        "stores": fitted(records, "storage"),
        "firmware": firmware,
        "graphics": listed["graphics"],
        "scsi-buses": fitted(records, "scsi-adapters"),
        "networks": fitted(records, "networks"),
        "serial-lines": serial_lines(records),
        "property-groups": list(first, "setting-groups"),
        "usb-input": true,
        "clock": first["clock"],
        "engine": { ENGINE: quirks },
    });
    for key in ["description", "hostid-source"] {
        let value = [&listed[key], &first[key]]
            .into_iter()
            .find(|v| v.is_string());
        topology[key] = value.cloned().unwrap_or("".into());
    }
    Ok(topology)
}

/// The items any of `records` has, in the order of the largest, each with the
/// fewest nodes it comes with.
fn fitted(records: &[&Value], key: &str) -> Vec<Value> {
    let nodes = |record: &Value| record["nodes"].as_u64();
    let fewest = records.iter().filter_map(|r| nodes(r)).min();
    let Some(largest) = records.iter().max_by_key(|r| nodes(r)) else {
        return vec![];
    };
    list(largest, key)
        .iter()
        .map(|item| {
            let having = records.iter().filter(|r| list(r, key).contains(item));
            let least = having.filter_map(|r| nodes(r)).min();
            let mut item = item.clone();
            if least > fewest {
                item["min-nodes"] = least.into();
            }
            item
        })
        .collect()
}

/// Older engines list only `consoles`, which leaves out the IOC3 ports on Origin 300,
/// Origin 3000 and Onyx 3000; `-serial` options bind those in the order they are listed.
fn serial_lines(records: &[&Value]) -> Vec<Value> {
    let listing: Vec<&Value> = records
        .iter()
        .filter(|r| !list(r, "serial-lines").is_empty())
        .copied()
        .collect();
    if !listing.is_empty() {
        return fitted(&listing, "serial-lines");
    }
    let mut lines = fitted(records, "consoles");
    for (index, line) in lines.iter_mut().enumerate() {
        line["serial"] = index.into();
        line["chardev"] = line["argument"]
            .as_str()
            .and_then(|argument| argument.strip_prefix("-serial chardev:"))
            .into();
    }
    lines
}

fn processors(listed: &Value, records: &[&Value], populations: &[&Value]) -> Result<Vec<Value>> {
    let mut ids: Vec<&Value> = vec![];
    let offered = list(listed, "processor-options")
        .iter()
        .map(|option| &option["assembly"]["id"]);
    for id in offered.chain(records.iter().map(|r| &r["processor"]["id"])) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let selects = |record: &Value| {
        let options = record["machine-options"].as_str().unwrap_or_default();
        options.contains(",processor=")
    };
    let default = records.iter().find(|r| !selects(r)).unwrap_or(&records[0]);
    ids.into_iter()
        .map(|id| {
            let of_it: Vec<&Value> = records
                .iter()
                .filter(|r| r["processor"]["id"] == *id)
                .copied()
                .collect();
            let taken: Vec<_> = populations
                .iter()
                .filter(|p| of_it.iter().any(|r| r["cpus-per-node"] == ***p))
                .collect();
            let option = list(listed, "processor-options")
                .iter()
                .find(|option| option["assembly"]["id"] == *id);
            // An option no machine uses is listed but builds in no population.
            let (processor, memory, part) = match (of_it.first(), option) {
                (Some(record), _) => (
                    &record["processor"],
                    record["memory-per-node-mib"].clone(),
                    &record["default-cpu-model"],
                ),
                (None, Some(option)) => (
                    &option["assembly"],
                    json!({ "accepted": list(option, "accepted-memory-mib"), "default": 0 }),
                    &option["assembly"]["kind"],
                ),
                (None, None) => unreachable!("every id came from a record or an option"),
            };
            Ok(json!({
                "id": id,
                "default": default["processor"]["id"] == *id,
                "cpu-type": part,
                "clock-hz": processor["clock-hz"],
                "cache-mib": processor["cache-mib"],
                "populations": taken,
                "memory": {
                    "accepted-mib": memory["accepted"],
                    "default-mib": memory["default"],
                },
                "properties": settings(&of_it),
            }))
        })
        .collect()
}

/// The settings `records` take. A choice that stands for another value with
/// more nodes is left out: `pod` is one switch on one node and another on two.
fn settings(records: &[&Value]) -> Vec<Value> {
    let Some((first, others)) = records.split_first() else {
        return vec![];
    };
    let mut settings = list(first, "settings").to_vec();
    for setting in &mut settings {
        let name = setting["name"].clone();
        let Some(choices) = setting.get_mut("choices").and_then(Value::as_array_mut) else {
            continue;
        };
        choices.retain(|choice| {
            others.iter().all(|record| {
                list(record, "settings")
                    .iter()
                    .filter(|other| other["name"] == name)
                    .all(|other| list(other, "choices").contains(choice))
            })
        });
    }
    settings
}

/// What a launch of `build` is given, or none where the description is not
/// from this version.
pub(crate) fn launch_data(build: &Build) -> Result<Option<LaunchData>> {
    let Some(quirks) = build.engine.get(ENGINE) else {
        return Ok(None);
    };
    let mut quirks = Quirks::deserialize(quirks)?;
    let init_options = quirks
        .machine_options
        .remove(&quirk_key(&build.cpus_per_node, &build.processor.id))
        .ok_or_else(|| format!("QEMU gave no machine options for {}", build.id))?;
    let mut machine_options = init_options.clone();
    // These have one CPU board and no population property.
    if !matches!(
        build.product.as_str(),
        "octane" | "octane2" | "o2" | "o2plus" | "indigo" | "magnum"
    ) {
        machine_options.push_str(&format!(",population={}", build.population()));
    }
    // This version describes defaults for an O2's board inputs, and does not
    // start without them. A later value on the command line wins.
    let on_board = |name: &str| name == "password-clear-input" || name.starts_with("rom-");
    for setting in build.settings.iter().filter(|s| on_board(&s.name)) {
        if let Some(value) = &setting.default {
            machine_options.push_str(&format!(",{}={value}", setting.name));
        }
    }
    Ok(Some(LaunchData {
        machine_options,
        init_options,
        fixed_options: if quirks.debug_leds_off {
            ",debug-leds=off".into()
        } else {
            String::new()
        },
        image_geometry: quirks.image_geometry,
    }))
}

#[cfg(test)]
mod tests {
    use origami_machine::Build;
    use std::collections::BTreeSet;

    /// What a guest can tell about a machine, one line for each fact.
    fn seen(build: &Build) -> String {
        let mut build = build.clone();
        // The fixture leaves out the smaller machines this is known from.
        build.stores.iter_mut().for_each(|s| s.min_nodes = None);
        build.scsi_buses.iter_mut().for_each(|b| b.min_nodes = None);
        build.networks.iter_mut().for_each(|n| n.min_nodes = None);
        let mut out = format!(
            "{} {} {} {:?} {:?}\n{}\n{:?} {:?}\n{:?}\n{:?}\n",
            build.id,
            build.product,
            build.machine,
            build.cpus_per_node,
            build.processor.part,
            build.processor,
            build.memory,
            build.hostid_source,
            build.stores,
            build.scsi_buses,
        );
        for network in &build.networks {
            out += &format!("{network:?}\n");
        }
        out += &format!(
            "{:?} {:?} {}\n",
            origami_machine::serial::default_console(&build).unwrap(),
            build.clock.as_ref().map(|c| c.default_icount_shift),
            build.usb_input
        );
        out
    }

    fn setting_names(build: &Build) -> BTreeSet<&str> {
        build.settings.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn a_released_qemus_whole_list_keeps_every_machine_and_its_options() {
        let packed = include_bytes!("../tests/fixtures/qemu-sgi-machines-release-6.json.gz");
        let list: serde_json::Value =
            serde_json::from_reader(flate2::read::GzDecoder::new(packed.as_slice())).unwrap();
        let machines = crate::describe::read(&list).unwrap();
        let records = list["offerings"].as_array().unwrap();
        assert_eq!(records.len(), 178);
        assert_eq!(machines.configurations().len(), records.len());
        for record in records {
            let build = crate::test_build(&machines, record["id"].as_str().unwrap());
            assert!(record["id"] == *build.id.to_string());
            let count = |key: &str| record[key].as_array().unwrap().len();
            let listed = build.stores.iter().filter(|store| !store.is_prom());
            assert_eq!(listed.count(), count("storage"), "{}", build.id);
            assert_eq!(build.networks.len(), count("networks"), "{}", build.id);
            let data = crate::launch_data(&build).unwrap();
            assert!(record["machine-options"] == *data.init_options);
        }
    }

    #[test]
    fn both_versions_build_the_same_machine() {
        let new = crate::test_machines_v4();
        let mut compared = 0;
        for old in crate::test_machines().configurations() {
            let now = new.configuration(&old.id);
            let now = now.unwrap_or_else(|| panic!("schema 4 has no {}", old.id));
            for (old, now) in seen(&old).lines().zip(seen(&now).lines()) {
                assert_eq!(old, now);
            }
            assert_eq!(setting_names(&old), setting_names(&now), "{}", old.id);
            // Version 3 left the Origin 3000's IOC3 ports off its list.
            let ports = origami_machine::serial::console_choices(&now);
            for port in origami_machine::serial::console_choices(&old) {
                assert!(ports.contains(&port), "{} {port:?}", old.id);
            }
            compared += 1;
        }
        assert_eq!(compared, 53);
    }
}
