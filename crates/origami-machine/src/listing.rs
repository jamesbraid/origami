//! What `origami machines` prints: a table of presets, or one preset's
//! graphics and processor choices. Everything but the machine names comes
//! from the machine list QEMU reports.

use crate::graphics::{self, Pipe, Product, Slot};
use crate::{Build, Description, Result};

/// Where the output wraps.
const WIDTH: usize = 80;

/// Machine names by topology, in the order the table lists families. The
/// machine list carries no product names, so these are the one thing here
/// QEMU does not supply; a topology missing here keeps its own name.
const NAMES: &[(&str, &str)] = &[
    ("origin200", "Origin 200"),
    ("origin200-dual", "Origin 200 dual"),
    ("origin200-gigachannel", "Origin 200"),
    ("origin2000-deskside", "Origin 2000 deskside"),
    ("origin2000-rack", "Origin 2000 rack"),
    ("onyx2-deskside", "Onyx2 deskside"),
    ("onyx2-rack", "Onyx2 rack"),
    ("origin300", "Origin 300"),
    ("origin300-pci-expansion", "Origin 300 PCI expansion"),
    (
        "origin300-numalink-pci-expansion",
        "Origin 300 NUMAlink PCI expansion",
    ),
    ("origin350-ip53", "Origin 350"),
    ("origin350-ip59", "Origin 350 IP59"),
    ("origin3200", "Origin 3200"),
    ("origin3400", "Origin 3400"),
    ("origin3900-ip53", "Origin 3900"),
    ("origin3900-ip59", "Origin 3900 IP59"),
    ("onyx350-ip53", "Onyx 350"),
    ("onyx350-ip59", "Onyx 350 IP59"),
    ("onyx4", "Onyx 4"),
    ("onyx3000", "Onyx 3000"),
    ("onyx3400-ir", "Onyx 3400"),
    ("octane", "Octane"),
    ("octane2", "Octane2"),
    ("fuel", "Fuel"),
    ("o2", "O2"),
    ("o2plus", "O2+"),
    ("magnum", "MIPS Magnum"),
    ("tezro-ip53", "Tezro"),
    ("tezro-ip59", "Tezro IP59"),
    ("tezro-one-processor", "Tezro"),
    ("tezro-rack-ip53", "Tezro rack"),
    ("tezro-rack-ip59", "Tezro rack IP59"),
    ("indy", "Indy"),
    ("indigo2", "Indigo2"),
];

/// The name a person knows a topology by, or the topology itself.
pub fn machine_name(topology: &str) -> &str {
    NAMES
        .iter()
        .find(|(name, _)| *name == topology)
        .map_or(topology, |(_, human)| human)
}

/// The presets in family order, a family keeping the order the presets are
/// defined in.
fn ordered(machines: &Description) -> Vec<(String, Build)> {
    let mut presets = crate::presets(machines);
    let rank = |build: &Build| {
        NAMES
            .iter()
            .position(|(name, _)| *name == build.topology)
            .unwrap_or(NAMES.len())
    };
    presets.sort_by_key(|(_, build)| rank(build));
    presets
}

/// The pipes a preset fits when created without graphics options.
fn default_pipes(machines: &Description, name: &str, build: &Build) -> Result<Vec<Pipe>> {
    let request = crate::profiles::graphics_request(name, None, None, Default::default(), None);
    graphics::select(machines, &build.topology, build.nodes, &request)
}

fn find_slot<'a>(machines: &'a Description, build: &Build, name: &str) -> Option<&'a Slot> {
    graphics::record(machines, &build.topology)?
        .slots
        .iter()
        .find(|slot| slot.name == name)
}

fn find_product<'a>(machines: &'a Description, build: &Build, pipe: &Pipe) -> Option<&'a Product> {
    let slot = find_slot(machines, build, &pipe.slot)?;
    let family = slot.families.iter().find(|f| f.family == pipe.family)?;
    family.products.iter().find(|p| p.product == pipe.product)
}

/// A pipe's product named briefly: the name in its last brackets where it
/// has some ("Solid IMPACT (SI)" is SI), else the whole name. A pipe in a
/// GIGAchannel position says so.
fn short_name(machines: &Description, build: &Build, pipe: &Pipe) -> String {
    let name = find_product(machines, build, pipe).map_or(pipe.product.as_str(), |p| p.label());
    let short = match name
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" ("))
    {
        Some((_, inner)) => inner,
        None => name,
    };
    let gigachannel = find_slot(machines, build, &pipe.slot)
        .is_some_and(|slot| slot.description.starts_with("GIGAchannel"));
    if gigachannel {
        format!("{short} (GIGAchannel)")
    } else {
        short.to_string()
    }
}

/// `text` wrapped to the output width, later lines indented by `indent`.
fn wrap(text: &str, indent: usize) -> String {
    let lead = text.len() - text.trim_start().len();
    let mut out = " ".repeat(lead);
    let mut line = lead;
    let mut first = true;
    for word in text.split_whitespace() {
        if first {
            first = false;
        } else if line + 1 + word.len() > WIDTH {
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            line = indent;
        } else {
            out.push(' ');
            line += 1;
        }
        out.push_str(word);
        line += word.len();
    }
    out
}

/// `1 CPU`, `0 CPUs`, `2 CPUs`.
pub fn plural(count: u32, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// Whether `text` holds something shaped like a configuration, preset or
/// topology id, such as `fuel.1` or `origin200-1`: lowercase letters or
/// digits, then `.` or `-`, then a digit. Labels for people never do.
pub fn looks_like_id(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.windows(3).any(|w| {
        (w[0].is_ascii_lowercase() || w[0].is_ascii_digit())
            && (w[1] == '.' || w[1] == '-')
            && w[2].is_ascii_digit()
    })
}

/// What a person picks in New Machine: the product, its nodes where it has
/// several, its CPUs and, where the configuration names a processor, which one.
pub fn build_label(build: &Build) -> String {
    // The table above lists it as an Origin 200; a picker needs the two apart.
    let mut label = match build.topology.as_str() {
        "origin200-gigachannel" => "Origin 200 GIGAchannel",
        topology => machine_name(topology),
    }
    .to_string();
    if build.nodes > 1 {
        label += &format!(", {}", plural(build.nodes, "node"));
    }
    label += &format!(", {}", plural(build.cpus, "CPU"));
    if build.cpus_per_node.first() < build.cpus_per_node.last() {
        label += ", smaller node first";
    }
    if build.selects_processor {
        let p = &build.processor;
        label += &format!(
            ", {} {} MHz, {} MB cache",
            p.part,
            p.clock_hz / 1_000_000,
            p.cache_mib
        );
    }
    label
}

/// One table of the presets: name, machine, CPUs and default graphics.
pub fn table(machines: &Description) -> Result<String> {
    table_with(machines, None)
}

/// The presets of `other` that `machines` does not have.
fn only_in(other: &Description, machines: &Description) -> Vec<(String, Build)> {
    let known = crate::presets(machines);
    let mut extra = ordered(other);
    extra.retain(|(name, _)| !known.iter().any(|(k, _)| k == name));
    extra
}

/// [`table`], then the presets only the iris engine has, marked as such.
pub fn table_with(machines: &Description, iris: Option<&Description>) -> Result<String> {
    let mut rows = vec![];
    let extra = iris.map(|iris| {
        only_in(iris, machines)
            .into_iter()
            .map(move |p| (iris, p, true))
    });
    let own = ordered(machines).into_iter().map(|p| (machines, p, false));
    for (machines, (name, build), iris_only) in own.chain(extra.into_iter().flatten()) {
        let pipes = default_pipes(machines, &name, &build)?;
        let graphics = if pipes.is_empty() && built_in_graphics(&build) {
            "built in".to_string()
        } else if pipes.is_empty() {
            "none".to_string()
        } else {
            pipes
                .iter()
                .map(|pipe| short_name(machines, &build, pipe))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let graphics = if iris_only {
            format!("{graphics} (iris engine only)")
        } else {
            graphics
        };
        rows.push((
            name,
            machine_name(&build.topology).to_string(),
            build.cpus.to_string(),
            graphics,
        ));
    }
    let width = |column: fn(&(String, String, String, String)) -> usize| {
        rows.iter().map(column).max().unwrap_or(0)
    };
    let (preset, machine, cpus) = (
        width(|r| r.0.len()).max("PRESET".len()),
        width(|r| r.1.len()).max("MACHINE".len()),
        width(|r| r.2.len()).max("CPUS".len()),
    );
    let mut out = format!(
        "{:preset$}  {:machine$}  {:>cpus$}  GRAPHICS\n",
        "PRESET", "MACHINE", "CPUS"
    );
    for (name, machine_name, smp, graphics) in &rows {
        out.push_str(&format!(
            "{name:preset$}  {machine_name:machine$}  {smp:>cpus$}  {graphics}\n"
        ));
    }
    out.push_str("\nEverything here is experimental.\n");
    out.push_str("Details and graphics choices: origami presets PRESET\n");
    Ok(out)
}

/// The graphics refusals of a machine's slots, each once: what is refused
/// and why.
fn refusals(machines: &Description, build: &Build) -> Vec<String> {
    let Some(record) = graphics::record(machines, &build.topology) else {
        return vec![];
    };
    let mut refused: Vec<String> = vec![];
    for slot in graphics::slots(record, build.nodes) {
        for refusal in &slot.refusals {
            let what = refusal
                .product
                .as_deref()
                .and_then(|product| graphics::product_name(machines, product))
                .or_else(|| graphics::family_name(machines, &refusal.family))
                .unwrap_or(&refusal.family);
            let settings: String = refusal
                .settings
                .iter()
                .map(|s| format!(" with {}={}", s.name, s.value))
                .collect();
            let line = format!("{what}{settings}: {}", refusal.reason);
            if !refused.contains(&line) {
                refused.push(line);
            }
        }
    }
    if !record.headless {
        if let Some(reason) = &record.headless_refused {
            refused.push(format!("No graphics: {reason}"));
        }
    }
    refused
}

/// A board's open settings as `name=a|b*|c`, the default starred. A slot
/// that fits the board by default may set its own default values.
fn settings(record: &graphics::Graphics, product: &Product) -> String {
    let fitted = record
        .slots
        .iter()
        .filter_map(|slot| slot.default.as_ref())
        .find(|default| default.product == product.product);
    product
        .settings
        .iter()
        .filter(|setting| setting.values.len() > 1)
        .map(|setting| {
            let chosen = fitted
                .and_then(|d| d.settings.iter().find(|s| s.name == setting.name))
                .map_or(setting.default.as_str(), |s| s.value.as_str());
            let values: Vec<_> = setting
                .values
                .iter()
                .map(|v| format!("{}{}", v.value, if v.value == chosen { "*" } else { "" }))
                .collect();
            format!("{}={}", setting.name, values.join("|"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What each setting of `build` takes, one line each: the kind of value,
/// the slots a list has, and the default with how well it is known.
fn setting_lines(machines: &Description, name: &str, build: &Build) -> Vec<String> {
    build
        .settings
        .iter()
        .map(|setting| {
            let definition = machines
                .properties
                .iter()
                .find(|definition| definition.name == setting.name);
            let kind = definition.map_or("value".to_string(), |definition| match definition.kind {
                crate::settings::Kind::Enum => definition.values.join("|"),
                kind => format!("{kind:?}").to_ascii_lowercase(),
            });
            let mut line = format!("{} ({kind})", setting.name);
            if let Some(slots) = &setting.slots {
                line.push_str(&format!(" slots {}", slots.keys.join(" ")));
            }
            if !setting.choices.is_empty() {
                let names: Vec<_> = setting.choices.iter().map(|c| c.name.as_str()).collect();
                line.push_str(&format!(" names {}", names.join(" ")));
            }
            let preset = crate::profiles::starter(name)
                .and_then(|profile| profile.settings.iter().find(|(n, _)| *n == setting.name));
            // A preset's value is what a new machine gets, whatever the default.
            match (&setting.default, &setting.default_provenance) {
                _ if preset.is_some() => {
                    line.push_str(&format!(", preset sets {}", preset.map_or("", |p| p.1)))
                }
                (Some(value), Some(how)) => line.push_str(&format!(", default {value} ({how})")),
                (Some(value), None) => line.push_str(&format!(", default {value}")),
                (None, _) if setting.required => line.push_str(", required"),
                (None, _) => (),
            }
            line
        })
        .collect()
}

/// One preset: its defaults, the graphics it takes and refuses, and the
/// processor modules it offers.
pub fn detail(machines: &Description, name: &str) -> Result<String> {
    let build = crate::preset(machines, name)?;
    detail_of(machines, name, &build)
}

/// Whether the configuration has graphics with no choice of board. An engine with no
/// graphics records (iris) says so in its own data instead.
fn built_in_graphics(build: &Build) -> bool {
    graphics::built_in(&build.topology)
        || build
            .engine
            .values()
            .any(|data| data["display"].as_bool() == Some(true))
}

fn detail_of(machines: &Description, name: &str, build: &Build) -> Result<String> {
    let pipes = default_pipes(machines, name, build)?;
    let mut header = format!(
        "{name}: {}, {}, {} MiB per node, ",
        machine_name(&build.topology),
        plural(build.cpus, "CPU"),
        crate::profiles::default_memory(build)
    );
    match pipes.as_slice() {
        [] if built_in_graphics(build) => header.push_str("built-in graphics"),
        [] => header.push_str("no graphics"),
        pipes => {
            let fitted: Vec<_> = pipes
                .iter()
                .map(|pipe| format!("{} in {}", short_name(machines, build, pipe), pipe.slot))
                .collect();
            header.push_str(&fitted.join(", "));
        }
    }
    let mut out = wrap(&header, 4) + "\n";

    if let Some(record) = graphics::record(machines, &build.topology) {
        let mut choices: Vec<(&str, &str, String)> = vec![];
        for slot in graphics::slots(record, build.nodes) {
            for product in slot.families.iter().flat_map(|f| &f.products) {
                if !choices.iter().any(|(id, ..)| *id == product.product) {
                    choices.push((&product.product, product.label(), settings(record, product)));
                }
            }
        }
        if !choices.is_empty() || record.headless {
            out.push_str(
                "\nGraphics (create --graphics PRODUCT [--graphics-slot SLOT]; * = default):\n",
            );
            let id_width = choices.iter().map(|(id, ..)| id.len()).max().unwrap_or(0);
            let id_width = id_width.max("none".len());
            let marked = |chosen: bool| if chosen { " (default)" } else { "" };
            for (id, product_name, settings) in choices {
                let chosen = pipes.iter().any(|pipe| pipe.product == id);
                out.push_str(&format!(
                    "  {id:id_width$}  {product_name}{}\n",
                    marked(chosen)
                ));
                if !settings.is_empty() {
                    let indent = id_width + 4;
                    let line = format!("{}settings: {settings}", " ".repeat(indent));
                    out.push_str(&wrap(&line, indent + "settings: ".len()));
                    out.push('\n');
                }
            }
            if record.headless {
                out.push_str(&format!("  none{}\n", marked(pipes.is_empty())));
            }
        }
        if record.max_pipes > 1 && !pipes.is_empty() {
            out.push_str(&format!(
                "\n{}\n",
                wrap(
                    &format!(
                        "Pipes: 1 to {} (create --graphics-pipes N); a pipe on a node board \
                         the preset lacks adds that node",
                        record.max_pipes
                    ),
                    2
                )
            ));
        }
        let slots: Vec<_> = graphics::slots(record, build.nodes)
            .map(|slot| slot.name.as_str())
            .collect();
        if !slots.is_empty() {
            out.push_str(&format!(
                "\n{}\n",
                wrap(&format!("Slots: {}", slots.join(", ")), 2)
            ));
        }
    }

    let refused = refusals(machines, build);
    if !refused.is_empty() {
        out.push_str("\nNot offered:\n");
        for line in refused {
            out.push_str(&wrap(&format!("  {line}"), 4));
            out.push('\n');
        }
    }

    let settings = setting_lines(machines, name, build);
    if !settings.is_empty() {
        out.push_str("\nSettings (create --set NAME[.SLOT]=VALUE):\n");
        for line in settings {
            out.push_str(&wrap(&format!("  {line}"), 4));
            out.push('\n');
        }
    }

    let modules = crate::profiles::processor_options(machines, &build.topology);
    if !modules.is_empty() {
        let ids: Vec<_> = modules
            .iter()
            .enumerate()
            .map(|(index, module)| {
                let default = if index == 0 { " (default)" } else { "" };
                format!("{}{default}", module.id)
            })
            .collect();
        let line = format!(
            "Processor modules (create --processor ID): {}",
            ids.join(", ")
        );
        out.push_str(&format!("\n{}\n", wrap(&line, 2)));
    }
    Ok(out)
}

/// Every preset's detail, in table order, a blank line between.
pub fn all(machines: &Description) -> Result<String> {
    all_with(machines, None)
}

/// [`all`], then the presets only the iris engine has, marked as such.
pub fn all_with(machines: &Description, iris: Option<&Description>) -> Result<String> {
    let mut sections = vec![];
    for (name, build) in ordered(machines) {
        sections.push(detail_of(machines, &name, &build)?);
    }
    if let Some(iris) = iris {
        for (name, build) in only_in(iris, machines) {
            let detail = detail_of(iris, &name, &build)?;
            sections.push(format!("{detail}iris engine only.\n"));
        }
    }
    Ok(sections.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_lists_each_preset_in_family_order() {
        assert_eq!(
            table(&crate::test_machines()).unwrap(),
            "\
PRESET                       MACHINE               CPUS  GRAPHICS
origin200-1                  Origin 200               1  none
origin200-2                  Origin 200               2  none
origin200-rad4               Origin 200               2  RAD4
origin200-dual               Origin 200 dual          4  none
origin200-impact             Origin 200               1  SI (GIGAchannel)
origin2000-impact            Origin 2000 deskside     2  SI
origin2000-8                 Origin 2000 rack         8  none
onyx2-infinite-reality       Onyx2 deskside           4  InfiniteReality2
onyx2-rack-infinite-reality  Onyx2 rack               1  InfiniteReality3
origin300-2                  Origin 300               2  none
origin3200                   Origin 3200              8  none
origin3400                   Origin 3400             16  none
origin3900                   Origin 3900             16  none
onyx350                      Onyx 350                 4  VPro V12
onyx3000-vpro                Onyx 3000                8  VPro V12
onyx3400-infinite-reality    Onyx 3400               16  InfiniteReality3
octane-impact                Octane                   1  SI
octane2-impact               Octane2                  1  SI
octane2-vpro                 Octane2                  1  VPro V12
fuel-1                       Fuel                     1  VPro V12
o2                           O2                       1  built in
tezro                        Tezro                    4  VPro V12

Everything here is experimental.
Details and graphics choices: origami presets PRESET
"
        );
    }

    #[test]
    fn the_o2_detail_shows_the_inputs_its_preset_sets() {
        let machines = crate::test_machines();
        let o2 = detail(&machines, "o2").unwrap();
        assert!(
            o2.starts_with("o2: O2, 1 CPU, 1024 MiB per node, built-in graphics"),
            "{o2}"
        );
        for line in [
            "password-clear-input (0|1), preset sets 1",
            "rom-at29c040a-protection (disabled|enabled), preset sets disabled",
            "rom-at29c040a-lower-lock (unlocked|locked), preset sets unlocked",
            "rom-at29c040a-upper-lock (unlocked|locked), preset sets unlocked",
            "identity-eprom-file (file)",
        ] {
            assert!(o2.contains(line), "{line}\n{o2}");
        }
        assert!(!o2.contains("required"), "{o2}");
    }

    #[test]
    fn an_iris_machine_with_a_display_is_not_called_headless() {
        let mut machines = crate::test_machines();
        let topology = crate::preset(&machines, "origin200-1").unwrap().topology;
        let origin200 = machines.topologies.iter_mut();
        let origin200 = origin200.filter(|t| t.name == topology).next();
        origin200
            .unwrap()
            .engine
            .insert("iris".into(), serde_json::json!({"display": true}));
        let text = detail(&machines, "origin200-1").unwrap();
        assert!(
            text.lines().next().unwrap().ends_with("built-in graphics"),
            "{text}"
        );
        let table = table(&machines).unwrap();
        let row = table
            .lines()
            .find(|line| line.starts_with("origin200-1 "))
            .unwrap();
        assert!(row.ends_with("built in"), "{row}");
    }

    #[test]
    fn a_detail_view_lists_choices_slots_and_refusals_once() {
        let machines = crate::test_machines();
        assert_eq!(
            detail(&machines, "octane-impact").unwrap(),
            "\
octane-impact: Octane, 1 CPU, 128 MiB per node, SI in widget-11

Graphics (create --graphics PRODUCT [--graphics-slot SLOT]; * = default):
  si     Solid IMPACT (SI) (default)
  si-t   SI with texture
  ssi    SSI
  mxi    MXI
  esi    ESI
  esi-t  ESI with texture
  essi   ESSI
  emxi   EMXI
  none

Slots: widget-11, widget-9, widget-10, widget-12

Not offered:
  VPro: VPro V12 needs Crossbow 1.4, the ER power supply 060-0035-00x and PROM
    4.5 (007-4210-003), and this Octane presents Crossbow revision code 4 and
    the SR supply

Settings (create --set NAME[.SLOT]=VALUE):
  flash-select (boolean), default off (approximated)
  flash-strap (boolean), default off (approximated)
  idle-detect (boolean), default off (approximated)
  prid (integer), default 0x927 (inferred)
"
        );
        // An Origin 200 takes a processor module and is headless by default.
        let origin200 = detail(&machines, "origin200-1").unwrap();
        assert!(origin200.contains("  none (default)\n"), "{origin200}");
        assert!(
            origin200.contains("Processor modules (create --processor ID): r10000-180mhz-1mb"),
            "{origin200}"
        );
        // `--all` is every detail in table order.
        let all = all(&machines).unwrap();
        let first = all.find("origin200-1: ").unwrap();
        let last = all.find("fuel-1: ").unwrap();
        assert!(first < last && all.contains(&origin200), "{all}");
    }

    #[test]
    fn settings_list_their_values_with_the_default_starred() {
        let product: Product = serde_json::from_str(
            r#"{"product":"p","name":"P","description":"","fidelity":"","settings":[
              {"name":"rm-count","description":"","default":"2","changeable":true,
               "values":[{"value":"1","description":""},{"value":"2","description":""}]},
              {"name":"fixed","description":"","default":"a","changeable":false,
               "values":[{"value":"a","description":""}]}]}"#,
        )
        .unwrap();
        let record = crate::test_machines().topologies[0]
            .graphics
            .clone()
            .unwrap();
        assert_eq!(settings(&record, &product), "rm-count=1|2*");
    }

    #[test]
    fn every_configuration_has_a_label_with_no_raw_id() {
        let machines = crate::test_machines();
        for build in &machines.configurations() {
            let label = build_label(build);
            assert!(!looks_like_id(&label), "{label}");
            for id in [&build.id.to_string(), &build.product, &build.topology] {
                assert!(!label.contains(id.as_str()), "{label} shows {id}");
            }
            assert!(label.contains("CPU"), "{label}");
        }
        let mut labels: Vec<_> = machines.configurations().iter().map(build_label).collect();
        labels.sort();
        labels.dedup();
        assert_eq!(
            labels.len(),
            machines.configurations().len(),
            "two configurations share a label"
        );
        let by_id = |id: &str| {
            let o = machines.configuration(&id.parse().unwrap()).unwrap();
            build_label(&o)
        };
        assert_eq!(by_id("fuel.1"), "Fuel, 1 CPU");
        assert_eq!(by_id("octane2.1"), "Octane2, 1 CPU");
        assert!(by_id("origin300.4").starts_with("Origin 300, 4 CPUs"));
        assert!(by_id("onyx2-deskside.2-2").contains("2 nodes, 4 CPUs"));
    }

    #[test]
    fn ids_are_told_from_labels() {
        for id in ["fuel.1", "origin200-1", "octane2.1.iris"] {
            assert!(looks_like_id(id), "{id}");
        }
        for label in [
            "Fuel, 1 CPU",
            "Origin 200, 2 CPUs, R12000 270 MHz, 4 MB cache",
        ] {
            assert!(!looks_like_id(label), "{label}");
        }
    }

    #[test]
    fn counts_are_plural_except_one() {
        let text = |n| format!("{} / {}", plural(n, "CPU"), plural(n, "node"));
        assert_eq!(text(0), "0 CPUs / 0 nodes");
        assert_eq!(text(1), "1 CPU / 1 node");
        assert_eq!(text(2), "2 CPUs / 2 nodes");
    }
}
