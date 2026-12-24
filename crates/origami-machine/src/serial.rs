//! The serial lines a machine's console can use.

use crate::{Build, Result};

/// The file in `logs` of the serial line `line`. A line of a module is named
/// `001i11/ioc3_a`, and a file name takes no slash.
pub fn log_name(line: &str) -> String {
    format!("serial-{}.log", line.replace('/', "-"))
}

/// The serial lines a console can use, as (`-serial` index, name, whether it
/// is the primary console); lines of other nodes are not offered.
fn console_ports(build: &Build) -> impl Iterator<Item = (usize, &str, bool)> {
    build
        .consoles
        .iter()
        .take_while(|line| line.node == 0)
        .filter(|line| matches!(line.kind.as_str(), "console" | "second-port" | "tablet"))
        .filter_map(|line| {
            let name = line.chardev.as_deref()?;
            Some((line.serial? as usize, name, line.kind == "console"))
        })
}

/// A serial line a console can use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsolePort {
    pub name: String,
    /// Whether it is the machine's default console.
    pub primary: bool,
    /// The `-serial` index the line takes.
    pub index: usize,
}

/// The lines a console choice can name, in `-serial` order.
pub fn console_choices(build: &Build) -> Vec<ConsolePort> {
    console_ports(build)
        .map(|(index, name, primary)| ConsolePort {
            name: name.into(),
            primary,
            index,
        })
        .collect()
}

/// The machine's default console: the machine list's line of kind console.
pub fn default_console(build: &Build) -> Result<&str> {
    console_ports(build)
        .find(|(_, _, primary)| *primary)
        .map(|(_, name, _)| name)
        .ok_or_else(|| format!("{} lists no node 0 console", build.product).into())
}

/// The `-serial` index of a console port, by default the machine list's.
pub fn console_line(build: &Build, port: Option<&str>) -> Result<usize> {
    let port = match port {
        Some(port) => port,
        None => default_console(build)?,
    };
    console_ports(build)
        .find(|(_, name, _)| *name == port)
        .map(|(index, _, _)| index)
        .ok_or_else(|| {
            let names: Vec<_> = console_ports(build).map(|(_, name, _)| name).collect();
            format!(
                "{} has no {port} console; choose {}",
                build.product,
                names.join(" or ")
            )
            .into()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::describe::SerialLine;
    use crate::{preset, test_machines};

    #[test]
    fn serial_lines_add_the_ports_the_console_list_leaves_out() {
        let machines = test_machines();
        let origin300 = preset(&machines, "origin300-2").unwrap();
        assert_eq!(
            console_ports(&origin300).collect::<Vec<_>>(),
            [(0, "l1", true), (1, "ioc3_a", false), (2, "ioc3_b", false)]
        );
    }

    #[test]
    fn console_line_follows_the_machine_list_and_choice() {
        let machines = test_machines();
        // Fuel's machine list entry gives l1 (its console), then IOC3 ports A and B.
        let fuel = &preset(&machines, "fuel-1").unwrap();
        assert_eq!(default_console(fuel).unwrap(), "l1");
        assert_eq!(
            console_ports(fuel).collect::<Vec<_>>(),
            [(0, "l1", true), (1, "ioc3_a", false), (2, "ioc3_b", false)]
        );
        assert_eq!(console_line(fuel, Some("ioc3_a")).unwrap(), 1);

        // Only node 0 lines of console kinds are offered.
        let mut origin2000 = preset(&machines, "origin2000-8").unwrap().clone();
        origin2000.consoles.push(SerialLine {
            kind: "second-port".into(),
            node: 1,
            chardev: Some("node1_ioc3_a".into()),
            serial: Some(4),
            at: None,
        });
        assert_eq!(
            console_ports(&origin2000).collect::<Vec<_>>(),
            [(0, "ioc3_a", true), (1, "ioc3_b", false)]
        );
        let error = console_line(&origin2000, Some("elsc"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ioc3_a or ioc3_b"), "{error}");
    }
}
