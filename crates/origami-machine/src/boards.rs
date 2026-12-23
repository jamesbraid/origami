//! Option boards in the I/O slots.

use crate::describe::{BoardProduct, BoardSlot, Description, Problem};
use crate::{graphics, vocabulary, Build, MachineFile, OptionBoard};

impl Description {
    /// The slot `board` names and what the engine calls the board, or why it
    /// cannot go there.
    pub fn option_board(
        &self,
        build: &Build,
        board: &OptionBoard,
    ) -> Result<(&BoardSlot, &BoardProduct), String> {
        let topology = &build.topology;
        let slots = self.topology(topology).map_or(&[][..], |t| &t.board_slots);
        let slot = slots
            .iter()
            .find(|slot| slot.name == board.slot)
            .ok_or_else(|| format!("{topology} has no slot {}", board.slot))?;
        if let Some(min) = slot.min_nodes.filter(|min| build.nodes < *min) {
            return Err(format!(
                "{topology} with {} has no slot {}; it needs {min}",
                crate::listing::plural(build.nodes, "node"),
                slot.name,
            ));
        }
        let names = vocabulary::get().exceptions(&self.engine);
        let id = &board.board;
        let engines = names.map_or(id.as_str(), |names| names.board_name(id));
        let product = slot.products.iter().find(|p| p.product == engines);
        let product = product.ok_or_else(|| {
            let takes = slot.products.iter().map(|p| &*p.product);
            let takes = takes.map(|name| names.map_or(name, |names| names.board_id(name)));
            format!(
                "{} takes no {id}; it takes {}",
                slot.name,
                takes.collect::<Vec<_>>().join(", ")
            )
        })?;
        if product.device.is_some() && slot.placement.is_empty() {
            let engine = &self.engine;
            return Err(format!(
                "{engine} does not say how a board goes in {}",
                slot.name
            ));
        }
        Ok((slot, product))
    }

    pub(crate) fn board_problems(&self, build: &Build, file: &MachineFile) -> Vec<Problem> {
        let mut problems = vec![];
        for (index, board) in file.board.iter().enumerate() {
            let taken = file.board[..index].iter().any(|b| b.slot == board.slot)
                || file.pipe.iter().any(|pipe| pipe.slot == board.slot);
            let checked = match self.option_board(build, board) {
                Ok(_) if taken => Err(format!("{} already holds a board", board.slot)),
                Ok((_, product)) => self.suits_graphics(build, file, product),
                Err(error) => Err(error),
            };
            if let Err(message) = checked {
                let part = format!("board/{}", board.slot);
                problems.push(Problem::new("board", &part, message));
            }
        }
        problems
    }

    /// A graphics pipe may need another base I/O board than the one chosen.
    fn suits_graphics(
        &self,
        build: &Build,
        file: &MachineFile,
        product: &BoardProduct,
    ) -> Result<(), String> {
        let needs = graphics::record(self, &build.topology)
            .filter(|_| !file.pipe.is_empty())
            .and_then(|record| record.machine_properties.as_ref());
        let Some(needs) = needs else { return Ok(()) };
        let clash = needs.properties.iter().any(|need| {
            let same = |p: &&graphics::Property| p.name == need.name;
            let ours = product.properties.iter().find(same);
            ours.is_some_and(|ours| ours.value != need.value)
        });
        if clash {
            return Err(format!(
                "graphics cannot run beside {}: {}",
                product.product, needs.reason
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::graphics::{self, Request};
    use crate::{test_machines, MachineFile, OptionBoard};
    use std::collections::BTreeMap;

    fn problems(id: &str, boards: &[(&str, &str)], graphics: Option<&str>) -> String {
        let machines = test_machines();
        let build = machines.configuration(&id.parse().unwrap()).unwrap();
        let request = Request {
            product: graphics,
            slot: graphics.map(|_| "io3"),
            ..Default::default()
        };
        let pipes = graphics::select(&machines, &build.topology, build.nodes, &request).unwrap();
        let mut file: MachineFile =
            crate::model::Machine::from_build(&build, None, None, pipes, BTreeMap::new()).to_file();
        file.board = boards
            .iter()
            .map(|(slot, board)| OptionBoard {
                slot: (*slot).into(),
                board: (*board).into(),
            })
            .collect();
        let (problems, _) = machines.check_parts(&build, &file, &[]);
        let messages: Vec<_> = problems.into_iter().map(|p| p.message).collect();
        messages.join("; ")
    }

    #[test]
    fn a_board_goes_in_any_slot_that_takes_it() {
        let deskside = "origin2000-deskside.2";
        assert_eq!(
            problems(deskside, &[("io1", "io6g"), ("io5", "menet")], Some("si")),
            ""
        );
        // The vocabulary's name for a board QEMU calls lsi53c810.
        assert_eq!(problems("o2.1", &[("pci", "pci-scsi-53c810")], None), "");
    }

    #[test]
    fn a_board_that_cannot_be_fitted_says_why() {
        let deskside = "origin2000-deskside.2";
        for (boards, graphics, message) in [
            (
                &[("io8", "menet")][..],
                None,
                "origin2000-deskside with 1 node has no slot io8; it needs 2",
            ),
            (
                &[("io1", "menet")],
                None,
                "io1 takes no menet; it takes io6, io6g",
            ),
            (
                &[("io3", "menet"), ("io3", "mscsi")],
                None,
                "io3 already holds a board",
            ),
            (&[("io3", "menet")], Some("si"), "io3 already holds a board"),
            (
                &[("io1", "io6")],
                Some("si"),
                "graphics cannot run beside io6: the plain BaseIO has no keyboard or mouse port; \
                 the BaseIO-G that an Onyx2 ships with has them",
            ),
        ] {
            assert_eq!(problems(deskside, boards, graphics), message);
        }
        assert_eq!(
            problems("o2.1", &[("pci", "menet")], None),
            "pci takes no menet; it takes pci-scsi-53c810"
        );
    }
}
