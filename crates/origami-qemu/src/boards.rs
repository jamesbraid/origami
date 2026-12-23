//! The option boards QEMU is given.

use origami_machine::graphics::Property;
use origami_machine::{Build, Description, MachineFile, Result};

pub struct Boards {
    /// What they add to the `-M` value.
    pub machine: String,
    pub devices: Vec<String>,
}

fn options<'a>(properties: impl IntoIterator<Item = &'a Property>) -> String {
    let one = |p: &Property| format!(",{}={}", p.name, p.value);
    properties.into_iter().map(one).collect()
}

pub fn arguments(machines: &Description, build: &Build, file: &MachineFile) -> Result<Boards> {
    let mut boards = Boards {
        machine: String::new(),
        devices: vec![],
    };
    let given = crate::graphics::machine_properties(machines, &build.topology, &file.pipe);
    for board in &file.board {
        let (slot, product) = machines.option_board(build, board)?;
        match &product.device {
            Some(device) => {
                let all = slot.placement.iter().chain(&product.properties);
                let device = format!("{device}{}", options(all));
                boards.devices.extend(["-device".into(), device]);
            }
            // The machine fits its default board without being told.
            None if slot.default.as_ref() == Some(&product.product) => (),
            None => {
                let own = product.properties.iter();
                let own = own.filter(|p| !given.iter().any(|g| g.name == p.name));
                boards.machine.push_str(&options(own));
            }
        }
    }
    Ok(boards)
}
