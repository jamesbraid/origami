//! The modules a machine is made of, their node boards and the cables between
//! them, as machine.toml and an engine both write them.

use serde::{Deserialize, Serialize};

/// An enclosure: a brick, or a whole machine of one module.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Module {
    /// Its location, as IRIX prints it: `001c04`, or a number.
    pub at: String,
    #[serde(rename = "type")]
    pub kind: String,
    /// The processors on each of its node boards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<u32>,
    /// The partition number its system controller holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<u32>,
}

/// Two ports joined, each `LOCATION/PORT`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Cable {
    pub ends: [String; 2],
}

/// The processors on every node board of a machine, in the order the guest numbers them: those
/// it has by number, and those on the modules it lists.
pub(crate) fn boards<'a>(
    nodes: &'a [u32],
    modules: &'a [Module],
) -> impl Iterator<Item = u32> + 'a {
    nodes
        .iter()
        .chain(modules.iter().flat_map(|module| &module.nodes))
        .copied()
}

/// The letter in the location `at`, None for a number, as every module but a
/// brick has: `001c07` is rack, letter and unit. Nothing at all for other text.
pub(crate) fn location_letter(at: &str) -> Option<Option<&str>> {
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if (1..=3).contains(&at.len()) && digits(at) && (at == "0" || !at.starts_with('0')) {
        return Some(None);
    }
    let (rack, letter, unit) = (at.get(..3)?, at.get(3..4)?, at.get(4..)?);
    // A rack has 62 units for bricks.
    let unit = unit
        .parse::<u8>()
        .ok()
        .filter(|_| unit.len() == 2 && digits(unit));
    let brick = digits(rack) && unit.is_some_and(|unit| (1..=62).contains(&unit));
    (brick && letter.bytes().all(|b| b.is_ascii_lowercase())).then_some(Some(letter))
}

/// The name now of a part such as `node4-flash`. Released QEMUs sorted the
/// four-node bricks of an Origin 3900 as text, so the third was the eleventh.
pub fn renumbered(product: &str, nodes: usize, name: &str) -> String {
    let split = name.split_once("node").and_then(|(start, rest)| {
        let end = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let node: usize = rest[..rest.len() - end.len()].parse().ok()?;
        Some((start, node, end))
    });
    let mut bricks: Vec<_> = (0..nodes / 4).collect();
    bricks.sort_by_key(usize::to_string);
    match split {
        Some((start, node, end)) if product == "origin3900" && node / 4 < bricks.len() => {
            format!("{start}node{}{end}", bricks[node / 4] * 4 + node % 4)
        }
        _ => name.into(),
    }
}

/// What a person calls a node board: its module's location, with its place
/// there where the module has several; its number in a standard machine.
pub fn board_name(modules: &[Module], index: usize) -> String {
    let mut first = 0;
    for module in modules {
        let place = index - first;
        if place < module.nodes.len() {
            return match module.nodes.len() {
                1 => module.at.clone(),
                _ => format!("{}/{place}", module.at),
            };
        }
        first += module.nodes.len();
    }
    index.to_string()
}
