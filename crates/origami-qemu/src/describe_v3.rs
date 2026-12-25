//! Reads the version-3 `query-sgi-machines` reply, which lists every machine
//! whole. Delete this module once no supported QEMU answers so.

use crate::describe::LaunchData;
use crate::ENGINE;
use origami_machine::modules::renumbered;
use origami_machine::vocabulary::{self, Topology};
use origami_machine::{Build, Module, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(crate) const VERSION: u64 = 3;

/// Whether `reply` is in this form: a newer one has a `schema`.
pub(crate) fn is_v3(reply: &Value) -> bool {
    reply["version"] == VERSION
}

/// What a version-3 launch needs spelled out, kept as the machine's engine
/// data.
#[derive(Deserialize, Serialize)]
struct Quirks {
    /// QEMU's own `-M` value.
    machine_options: String,
    debug_leds_off: bool,
    /// The options that go with an image given as a machine property.
    image_geometry: String,
}

fn list<'a>(record: &'a Value, key: &str) -> &'a [Value] {
    record[key].as_array().map_or(&[], Vec::as_slice)
}

fn text<'a>(record: &'a Value, key: &str) -> Result<&'a str> {
    record[key]
        .as_str()
        .ok_or_else(|| format!("a machine in the version-3 list has no {key}").into())
}

/// `reply` as a newer QEMU would have put it.
pub(crate) fn convert(reply: &Value) -> Result<Value> {
    let mut products: Vec<(&str, Vec<&Value>)> = vec![];
    let mut configurations = vec![];
    for record in list(reply, "offerings") {
        let name = text(record, "topology")?;
        let known = vocabulary::get().topology(name);
        let product = known.map_or(name, |known| known.product.as_str());
        let listed = list(reply, "topologies").iter().find(|t| t["name"] == name);
        let graphics = listed.map_or(Value::Null, |listed| listed["graphics"].clone());
        configurations.push(configuration(record, product, known, graphics)?);
        match products.iter_mut().find(|(known, _)| *known == product) {
            Some((_, records)) => records.push(record),
            None => products.push((product, vec![record])),
        }
    }
    let machines = products
        .iter()
        .map(|(name, records)| machine(name, records));
    Ok(json!({
        "machines": machines.collect::<Vec<_>>(),
        "configurations": configurations,
        "properties": list(reply, "setting-definitions"),
    }))
}

fn machine(name: &str, records: &[&Value]) -> Value {
    let mut processors: Vec<Value> = vec![];
    // A machine that names no processor has the usual one.
    let usual = records.iter().find(|record| {
        let topology = record["topology"].as_str().unwrap_or_default();
        let known = vocabulary::get().topology(topology);
        let options = record["machine-options"].as_str().unwrap_or_default();
        known.is_none_or(|known| known.processor.is_none()) && !options.contains(",processor=")
    });
    let default = &usual.unwrap_or(&records[0])["processor"]["id"];
    for record in records {
        let (processor, memory) = (&record["processor"], &record["memory-per-node-mib"]);
        if !processors
            .iter()
            .any(|known| known["id"] == processor["id"])
        {
            let of_it = records
                .iter()
                .filter(|r| r["processor"]["id"] == processor["id"]);
            let mut counts: Vec<_> = of_it
                .flat_map(|record| list(record, "cpus-per-node"))
                .filter_map(Value::as_u64)
                .collect();
            counts.sort_unstable_by(|a, b| b.cmp(a));
            counts.dedup();
            processors.push(json!({
                "cpus-per-node": counts,
                "id": processor["id"],
                "default": processor["id"] == *default,
                "cpu-type": record["default-cpu-model"],
                "clock-hz": processor["clock-hz"],
                "cache-mib": processor["cache-mib"],
                "memory": { "accepted-mib": memory["accepted"], "default-mib": memory["default"] },
            }));
        }
    }
    let first = records[0];
    // The topology the product's name stood for has its usual size.
    let usual = [name.to_string(), format!("{name}-ip53")];
    let usual = records
        .iter()
        .find(|r| usual.iter().any(|name| r["topology"] == **name));
    let usual = usual.unwrap_or(&records[0]);
    json!({
        "name": name,
        "sizes": [{ "nodes": list(usual, "cpus-per-node").len(), "smp": usual["smp"] }],
        "target": first["target"].as_str().unwrap_or(crate::describe::DEFAULT_ARCH),
        "processors": processors,
        "usb-input": true,
        "hostid-source": first["hostid-source"].as_str().unwrap_or_default(),
        "clock": first["clock"],
    })
}

fn configuration(
    record: &Value,
    product: &str,
    known: Option<&Topology>,
    mut graphics: Value,
) -> Result<Value> {
    let mut modules = known.map_or(vec![], |known| known.modules.clone());
    let counts: Vec<u32> = serde_json::from_value(record["cpus-per-node"].clone())?;
    let boards = modules.iter_mut().flat_map(|module| &mut module.nodes);
    for (board, count) in boards.zip(counts) {
        *board = count;
    }
    let mut stores = list(record, "storage").to_vec();
    let nodes = list(record, "cpus-per-node").len();
    let renumbered = |name: &str| renumbered(product, nodes, name);
    for store in &mut stores {
        let name = text(store, "name")?.to_owned();
        store["at"] = module_with(&modules, &name).into();
        store["name"] = renumbered(&name).into();
        store["property"] = name.into();
    }
    // `consoles` leaves out the IOC3 ports on Origin 300, Origin 3000 and Onyx 3000;
    // `-serial` options bind its lines in the order they are listed.
    let wired = list(record, "serial-lines");
    let listed = if wired.is_empty() {
        list(record, "consoles")
    } else {
        wired
    };
    let mut lines = listed.to_vec();
    for (index, line) in lines.iter_mut().enumerate() {
        let chardev = if wired.is_empty() {
            line["serial"] = index.into();
            let argument = line["argument"].as_str().unwrap_or_default();
            argument.strip_prefix("-serial chardev:")
        } else {
            line["chardev"].as_str()
        };
        let chardev = chardev.map(str::to_string);
        line["at"] = chardev
            .as_deref()
            .and_then(|name| module_with(&modules, name))
            .into();
        line["chardev"] = chardev.as_deref().map(renumbered).into();
    }
    // These were numbered by module once, though only the first takes a board.
    let slots = graphics.get_mut("slots").and_then(Value::as_array_mut);
    if let Some(slots) = slots {
        let needs = |slot: &Value| slot["requires"]["min-nodes"].as_u64();
        slots.retain(|slot| needs(slot).is_none_or(|needs| needs <= nodes as u64));
        let most = slots.len() as u64;
        let max = &mut graphics["max-pipes"];
        *max = max.as_u64().map_or(most, |max| max.min(most)).into();
    }
    let slots = graphics.get_mut("slots").and_then(Value::as_array_mut);
    let only = match &modules[..] {
        [only] => Some(only.at.as_str()),
        _ => None,
    };
    for slot in slots.into_iter().flatten() {
        let name = text(slot, "name")?;
        slot["name"] = name.trim_start_matches("m0-").into();
        slot["at"] = only.into();
    }
    let mut buses = list(record, "scsi-adapters").to_vec();
    for bus in &mut buses {
        bus["at"] = only.into();
    }
    let image_size = &record["firmware"]["size"];
    let mut firmware = list(record, "init-inputs").to_vec();
    if record["launch-recipe"] == "ip32" {
        let prom = firmware.iter_mut().find(|i| i["name"] == "boot-prom");
        if let Some(prom) = prom {
            prom["property"] = "rom-image".into();
        }
    }
    // A PROM no store is made from is listed only as the image to start with.
    if firmware.is_empty() && !record["firmware"].is_null() {
        firmware.push(json!({
            "name": "boot-prom", "kind": record["firmware"]["kind"], "required": true,
            "size": image_size,
        }));
    }
    let quirks = Quirks {
        machine_options: text(record, "machine-options")?.into(),
        debug_leds_off: record["needs-debug-leds-off"] == true,
        image_geometry: format!(",rom-size={image_size},rom-offset=0,rom-pad-byte=255"),
    };
    Ok(json!({
        "machine": product,
        "listed": !modules.is_empty(),
        "cabled": known.is_some_and(|known| !known.cables.is_empty()),
        "population": record["cpus-per-node"],
        "processor": record["processor"]["id"],
        "modules": modules,
        "cables": known.map_or(&[][..], |known| &known.cables),
        "stores": stores,
        "firmware": firmware,
        "graphics": graphics,
        "scsi-buses": buses,
        "networks": list(record, "networks"),
        "serial-lines": lines,
        "properties": list(record, "settings"),
        "property-groups": list(record, "setting-groups"),
        "engine": { ENGINE: quirks },
    }))
}

/// The location of the module that has what QEMU calls `name`: `node3-flash`,
/// `nvram1` or `l1_node2`, counted through the machine.
fn module_with<'a>(modules: &'a [Module], name: &str) -> Option<&'a str> {
    if let [only] = modules {
        return Some(&only.at);
    }
    let start = name.find("_node").map_or(0, |at| at + 1);
    let digits = name[start..].trim_start_matches(|c: char| !c.is_ascii_digit());
    let digits = digits.split(|c: char| !c.is_ascii_digit()).next();
    let number = match name.starts_with("l1") && start == 0 {
        true => 0,
        false => digits.and_then(|n| n.parse().ok()).unwrap_or(0),
    };
    let found = if name.starts_with("expansion") {
        modules.iter().find(|m| m.kind == "pci-expansion-module")
    } else if name.starts_with("node") || name.starts_with("l1") {
        let boards = modules.iter().flat_map(|m| m.nodes.iter().map(move |_| m));
        boards.clone().nth(number)
    } else {
        let io = ["i-brick", "ix-brick", "origin300-module"];
        let mut io = modules.iter().filter(|m| io.contains(&m.kind.as_str()));
        io.nth(number)
    };
    found.map(|module| module.at.as_str())
}

/// What a launch of `build` is given, or none where the description is not
/// from this version.
pub(crate) fn launch_data(build: &Build) -> Result<Option<LaunchData>> {
    let Some(quirks) = build.engine.get(ENGINE) else {
        return Ok(None);
    };
    let quirks = Quirks::deserialize(quirks)?;
    let mut machine_options = quirks.machine_options.clone();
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
        init_arguments: vec!["--machine".into(), quirks.machine_options],
        fixed_options: if quirks.debug_leds_off {
            ",debug-leds=off".into()
        } else {
            String::new()
        },
        image_geometry: quirks.image_geometry,
        names_cpu: true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use origami_machine::describe::Request;
    use origami_machine::model::Machine;
    use origami_machine::ConfigurationId;
    use std::collections::BTreeSet;

    /// What a guest can tell about a machine, one line for each fact.
    fn seen(build: &Build) -> String {
        // Version 3 lists the flash of a pipe the machine has no slot for.
        let stores = build.stores.iter().filter(|s| s.initial != "kona-flash");
        let stores = stores.map(|s| (s.file(), s.size, &s.initial));
        let stores: BTreeSet<_> = stores.collect();
        let buses = build.scsi_buses.iter().map(|b| (&b.bus, &b.targets));
        let mut out = format!(
            "{} {} {:?}\n{} {:?}\n{:?}\n{:?}\n",
            build.id,
            build.target,
            build
                .modules
                .iter()
                .filter(|_| build.listed)
                .collect::<Vec<_>>(),
            build.processor,
            build.memory,
            stores,
            buses.collect::<Vec<_>>(),
        );
        for network in &build.networks {
            out += &format!("{network:?}\n");
        }
        out += &format!(
            "{:?} {} {} {}\n",
            origami_machine::serial::default_console(build).unwrap(),
            build.hostid_source,
            build.clock.is_some(),
            build.usb_input,
        );
        out
    }

    #[test]
    fn a_released_qemus_whole_list_keeps_every_machine_and_its_options() {
        let list = crate::test_list_v3();
        let machines = crate::describe::read(&list).unwrap();
        let records = list["offerings"].as_array().unwrap();
        assert_eq!(records.len(), 194);
        let ids: BTreeSet<_> = machines.builds.iter().map(|b| b.id.to_string()).collect();
        assert_eq!(ids.len(), records.len(), "two records are one machine");
        for (record, build) in records.iter().zip(&machines.builds) {
            let count = |key: &str| record[key].as_array().unwrap().len();
            let listed = build.stores.iter().filter(|store| !store.is_prom());
            assert_eq!(listed.count(), count("storage"), "{}", build.id);
            assert_eq!(build.networks.len(), count("networks"), "{}", build.id);
            let data = crate::launch_data(build).unwrap();
            assert!(record["machine-options"] == *data.init_arguments[1]);
            // A machine finds itself, and its files have names of their own.
            let id: ConfigurationId = build.id.to_string().parse().unwrap();
            assert_eq!(id, build.id);
            let found = machines.find(&build.request()).unwrap();
            assert_eq!(found.id, build.id);
            let files: BTreeSet<_> = build.stores.iter().map(|s| s.file()).collect();
            assert_eq!(files.len(), build.stores.len(), "{}", build.id);
        }
    }

    #[test]
    fn an_o2_is_given_every_board_input_and_the_shape_of_its_flash() {
        let machines = crate::describe::read(&crate::test_list_v3()).unwrap();
        let o2 = crate::test_build(&machines, "o2.1");
        let data = crate::launch_data(&o2).unwrap();
        let geometry = ",rom-size=524288,rom-offset=0,rom-pad-byte=255";
        assert_eq!(data.image_geometry, geometry);
        for input in [
            ",password-clear-input=0",
            ",rom-at29c040a-lower-lock=unlocked",
        ] {
            assert!(
                data.machine_options.contains(input),
                "{}",
                data.machine_options
            );
        }
        assert!(!data.machine_options.contains("population"));
    }

    #[test]
    fn both_versions_build_the_same_machine() {
        let old = crate::describe::read(&crate::test_list_v3()).unwrap();
        let mut compared = 0;
        for new in &crate::test_machines().builds {
            let request = new.request();
            let Ok(old) = old.find(&request) else {
                continue;
            };
            for (old, new) in seen(&old).lines().zip(seen(new).lines()) {
                assert_eq!(old, new, "{}", request.product);
            }
            compared += 1;
        }
        assert_eq!(compared, 54);
    }

    #[test]
    fn a_released_qemus_topologies_are_all_known_by_name() {
        let list = crate::test_list_v3();
        for topology in list["topologies"].as_array().unwrap() {
            let name = topology["name"].as_str().unwrap();
            let known = vocabulary::get().topology(name);
            assert!(known.is_some(), "{name} is not in topologies.toml");
        }
    }

    #[test]
    fn a_product_has_the_same_usual_size_on_both_versions() {
        let old = crate::describe::read(&crate::test_list_v3()).unwrap();
        for new in crate::test_machines().machines {
            let size = new.sizes[0];
            let request = Request {
                product: new.name.clone(),
                ..Request::default()
            };
            let build = old.find(&request).unwrap();
            assert_eq!(
                (build.nodes, build.cpus),
                (size.nodes, size.smp),
                "{}",
                new.name
            );
        }
    }

    /// Released QEMUs had them in the order of their names, c10 before c2.
    #[test]
    fn a_node_number_means_the_same_brick_of_an_origin_3900_on_both_versions() {
        let list = crate::test_list_v3();
        let old = crate::describe::read(&list).unwrap();
        let new = crate::test_machines();
        for bricks in [12, 32] {
            let id = format!("origin3900.{}x4", bricks * 4);
            let topology = format!("origin3900-{bricks}cx");
            let mut topologies = list["topologies"].as_array().unwrap().iter();
            let topology = topologies.find(|t| t["name"] == *topology).unwrap();
            let was = |node: usize| {
                let mut modules = topology["modules"].as_array().unwrap().iter();
                let has = |m: &&Value| m["nodes"].as_array().unwrap().contains(&node.into());
                let module = modules.find(has).unwrap();
                format!(
                    "{:03}c{:02}",
                    module["rack"].as_u64().unwrap(),
                    module["initial-module-number"].as_u64().unwrap()
                )
            };
            let new = crate::test_build(&new, &id);
            let build = crate::test_build(&old, &id);
            let file = Machine::from_build(&build, None, None, vec![], Default::default());
            let (dir, none) = (std::path::Path::new("/m"), crate::runtime::Display::None);
            let args = crate::runtime::arguments(&old, dir, &file.to_file(), &build, none);
            let given = ",node8-flash=node40-flash,";
            assert!(args.unwrap().iter().any(|arg| arg.contains(given)));
            for store in build
                .stores
                .iter()
                .filter(|store| store.name.starts_with("node"))
            {
                let number = |name: &str| {
                    let number = name.trim_start_matches("node").trim_end_matches("-flash");
                    number.parse::<usize>().unwrap()
                };
                let now = &new.modules[number(&store.name) / 4].at;
                assert_eq!(was(number(store.property())), *now, "{}", store.name);
            }
        }
    }
}
