//! What is plugged into a machine's serial lines, beside its console.

use crate::{serial, Build, MachineFile, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use toml::Value;

/// The devices on one serial line, and their options.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Peripheral {
    /// The line, named as `console` names one.
    pub line: String,
    pub devices: Vec<String>,
    /// Each device's options, in a table of its name.
    #[serde(flatten)]
    pub options: BTreeMap<String, BTreeMap<String, Value>>,
}

/// The file that holds the number of the dongle on a line, which only host.toml
/// names. It stays there when the dongle is taken out.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NumberFile {
    pub line: String,
    pub number_file: String,
}

/// The values an option takes.
enum Takes {
    Number(i64, i64),
    Word(&'static [&'static str]),
    Text,
    Flag,
}

const DONGLE: &str = "discreet-dongle";
/// Only these go on one line together, on a Y cable.
const SHARING: [&str; 2] = ["wacom", DONGLE];

/// Every kind of device, with its options.
const KINDS: [(&str, &[(&str, Takes)]); 3] = [
    // Of the tablet, left out along each edge.
    ("wacom", &[("margin_percent", Takes::Number(0, 49))]),
    (DONGLE, &[]),
    (
        "sony-deck",
        &[
            ("model", Takes::Text),
            ("standard", Takes::Word(&["ntsc", "pal"])),
            ("drop_frame", Takes::Flag),
            ("start_timecode", Takes::Text),
            ("tape_minutes", Takes::Number(1, 1440)),
            ("preroll_seconds", Takes::Number(0, 60)),
        ],
    ),
];

impl Takes {
    /// What it takes, where that is not `value`.
    fn refuse(&self, value: &Value) -> Option<String> {
        match self {
            Self::Number(least, most) => {
                let fits = value
                    .as_integer()
                    .is_some_and(|n| (*least..=*most).contains(&n));
                (!fits).then(|| format!("a number from {least} to {most}"))
            }
            Self::Word(words) => {
                let fits = value.as_str().is_some_and(|word| words.contains(&word));
                (!fits).then(|| words.join(" or "))
            }
            Self::Text => (!value.is_str()).then(|| "text".into()),
            Self::Flag => (!value.is_bool()).then(|| "true or false".into()),
        }
    }
}

/// Check `[[peripheral]]` against the lines of `build` and what else is on them.
pub fn check(build: &Build, file: &MachineFile) -> Result<()> {
    if file.peripheral.is_empty() {
        return Ok(());
    }
    let lines = serial::console_choices(build);
    let console = match &file.machine.console {
        Some(console) => console,
        None => serial::default_console(build)?,
    };
    let mut seen = HashSet::new();
    for Peripheral {
        line,
        devices,
        options,
    } in &file.peripheral
    {
        if !lines.iter().any(|known| known.name == *line) {
            let names: Vec<_> = lines.iter().map(|known| &*known.name).collect();
            let names = names.join(", ");
            return Err(format!(
                "{} has no serial line {line}; choose {names}",
                build.product
            )
            .into());
        }
        if !seen.insert(line) {
            return Err(format!("serial line {line} has two [[peripheral]] entries").into());
        }
        if line == console {
            return Err(format!(
                "serial line {line} is the console, so it takes no {}",
                devices.join(" or ")
            )
            .into());
        }
        if file.port.iter().any(|port| port.name == *line) {
            return Err(format!(
                "serial line {line} is bound to a socket by [[port]], so it takes no device"
            )
            .into());
        }
        for device in devices {
            if !KINDS.iter().any(|(kind, _)| kind == device) {
                let kinds = KINDS.map(|(kind, _)| kind).join(", ");
                return Err(format!(
                    "serial line {line} has an unknown device {device}; choose {kinds}"
                )
                .into());
            }
        }
        let shared =
            devices.len() == 2 && SHARING.iter().all(|kind| devices.iter().any(|d| d == kind));
        if devices.len() != 1 && !shared {
            return Err(format!(
                "serial line {line} takes one device, or {} together",
                SHARING.join(" and ")
            )
            .into());
        }
        for (device, options) in options {
            let kind = KINDS.iter().find(|(kind, _)| kind == device);
            let Some((_, takes)) = kind.filter(|_| devices.contains(device)) else {
                return Err(format!(
                    "serial line {line} has options for {device}, which is not in its devices"
                )
                .into());
            };
            for (name, value) in options {
                let Some((_, takes)) = takes.iter().find(|(known, _)| known == name) else {
                    return Err(format!("the {device} on {line} has no option {name}").into());
                };
                if let Some(what) = takes.refuse(value) {
                    return Err(format!("{name} of the {device} on {line} must be {what}").into());
                }
            }
        }
    }
    Ok(())
}

/// Refuse a file with a dongle's number in the machine's folder `dir`, which a
/// copy of the machine would take along.
pub fn check_number_files(dir: &Path, file: &MachineFile) -> Result<()> {
    for NumberFile { line, number_file } in &file.number_file {
        let real = |path: &Path| dunce::canonicalize(path).unwrap_or_else(|_| path.into());
        let path = Path::new(number_file);
        if !path.is_absolute() || real(path).starts_with(real(dir)) {
            return Err(format!(
                "number_file for {line} must be a full path outside the machine's folder"
            )
            .into());
        }
    }
    Ok(())
}

/// Refuse to run a machine with a device on a serial line, which no engine has yet.
pub fn refuse(file: &MachineFile) -> Result<()> {
    match file.peripheral.first() {
        Some(on) => Err(format!(
            "no engine can run the {} on serial line {} yet; take its [[peripheral]] out of machine.toml",
            on.devices.join(" and "),
            on.line
        )
        .into()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "[[peripheral]]\nline = \"ioc3_b\"\n\
        devices = [\"wacom\", \"discreet-dongle\"]\n[peripheral.wacom]\nmargin_percent = 5\n";

    fn fuel(more: &str) -> MachineFile {
        let fuel = "format = 6\nproduct = \"fuel\"\nprocessors = 1\nmemory_per_node = \"512MiB\"\n";
        MachineFile::parse(&format!("{fuel}{more}")).unwrap()
    }

    #[test]
    fn a_device_goes_on_a_free_serial_line() {
        let machines = crate::test_machines();
        let error = |file: &MachineFile| {
            let build = machines.build(&file.machine).unwrap();
            check(&build, file).unwrap_err().to_string()
        };
        let good = fuel(ENTRY);
        check(&machines.build(&good.machine).unwrap(), &good).unwrap();
        for (from, to, message) in [
            ("ioc3_b", "ioc3_z", "has no serial line ioc3_z"),
            ("ioc3_b", "l1", "l1 is the console"),
            ("\"wacom\"", "\"mouse\"", "unknown device mouse"),
            ("\"wacom\"", "\"sony-deck\"", "takes one device"),
            (
                "l.wacom]",
                "l.sony-deck]",
                "ioc3_b has options for sony-deck, which is not in its devices",
            ),
            ("margin_percent", "size", "has no option size"),
            ("= 5", "= 50", "from 0 to 49"),
        ] {
            let error = error(&fuel(&ENTRY.replace(from, to)));
            assert!(error.contains(message), "{error}");
        }
        assert!(error(&fuel(&ENTRY.repeat(2))).contains("two [[peripheral]]"));
        let mut bound = good.clone();
        bound.port = vec![crate::PortBinding {
            name: "ioc3_b".into(),
            socket: "/run/b".into(),
            protocol: "raw".into(),
        }];
        assert!(error(&bound).contains("[[port]]"));
        let refused = refuse(&good).unwrap_err().to_string();
        assert!(
            refused.contains("wacom and discreet-dongle on serial line ioc3_b"),
            "{refused}"
        );
    }

    #[test]
    fn only_host_toml_names_the_file_with_the_dongles_number() {
        // A full path has a drive on Windows.
        let root = if cfg!(windows) { "C:" } else { "" };
        let (keys, number) = (format!("{root}/keys"), format!("{root}/keys/flame"));
        let mut file = fuel(ENTRY);
        file.number_file = vec![NumberFile {
            line: "ioc3_b".into(),
            number_file: number.clone(),
        }];
        let texts = crate::files::Texts::of(&file).unwrap();
        assert!(!texts.machine.contains("flame"), "{}", texts.machine);
        assert!(
            texts.host.contains(&format!("number_file = \"{number}\"")),
            "{}",
            texts.host
        );
        assert_eq!(texts.parse().unwrap(), file);
        check_number_files(Path::new(&format!("{root}/machines")), &file).unwrap();
        assert!(check_number_files(Path::new(&keys), &file).is_err());
        // Without the dongle a copy of the machine could still take it along.
        file.peripheral.clear();
        let file = crate::files::Texts::of(&file).unwrap().parse().unwrap();
        assert!(check_number_files(Path::new(&keys), &file).is_err());
    }
}
