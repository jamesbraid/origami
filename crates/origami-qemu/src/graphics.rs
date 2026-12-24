//! The graphics QEMU is given: the `-M` properties a pipe needs and one
//! `-device` for each pipe.

use origami_machine::graphics::{self, Pipe, Property};
use origami_machine::{Build, Result};

/// The `-M` properties `build` needs once it has a pipe.
pub fn machine_properties<'a>(build: &'a Build, pipes: &[Pipe]) -> &'a [Property] {
    let graphics = build.graphics.as_ref().filter(|_| !pipes.is_empty());
    graphics
        .and_then(|g| g.machine_properties.as_ref())
        .map_or(&[], |m| m.properties.as_slice())
}

/// The graphics arguments for `pipes`: one `-device` each, or `-vga none`
/// for a machine with no pipe that would get a default one.
pub fn arguments(build: &Build, pipes: &[Pipe]) -> Result<Vec<String>> {
    let Some(graphics) = &build.graphics else {
        return Ok(vec![]);
    };
    if pipes.is_empty() {
        return Ok(if graphics.slots.iter().any(|s| s.default.is_some()) {
            vec!["-vga".into(), "none".into()]
        } else {
            vec![]
        });
    }
    let mut args = vec![];
    for pipe in pipes {
        let (slot, family, product) = graphics
            .slots
            .iter()
            .find(|s| s.name == pipe.slot)
            .and_then(|slot| slot.offer(&pipe.product).map(|(f, p)| (slot, f, p)))
            .ok_or_else(|| {
                format!(
                    "{} does not offer {} in {}",
                    build.product, pipe.product, pipe.slot
                )
            })?;
        let mut device = family.device.clone();
        for property in &slot.placement {
            device.push_str(&format!(",{}={}", property.name, property.value));
        }
        device.push_str(&format!(",product={}", pipe.product));
        for setting in &product.settings {
            if let Some(value) = pipe.settings.get(&setting.name) {
                device.push_str(&format!(",{}={value}", setting.name));
            }
        }
        // Every pipe is named: the display arguments and screendump pick a
        // head by device id.
        device.push_str(&format!(",id={}", build.engine_slot(&pipe.slot)));
        args.extend(["-device".into(), device]);
    }
    Ok(args)
}

/// `-global DEVICE.PROPERTY=on` for each kind of board in `pipes` that draws
/// on the host GPU, when the machine asks for it. A failed GPU stops the
/// machine and never falls back, so this changes where the pixels are made.
pub fn host_gpu_arguments(build: &Build, pipes: &[Pipe], on: bool) -> Vec<String> {
    if !on {
        return vec![];
    }
    graphics::host_gpu_properties(build, pipes)
        .into_iter()
        .flat_map(|property| ["-global".into(), format!("{property}=on")])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{test_build, test_machines};
    use origami_machine::graphics::{select, Request};

    fn request<'a>(product: Option<&'a str>, slot: Option<&'a str>) -> Request<'a> {
        Request {
            product,
            slot,
            ..Default::default()
        }
    }

    #[test]
    fn each_pipe_is_a_device_and_no_pipe_may_turn_off_the_default_vga() {
        let machines = test_machines();
        let args = |id: &str, request| {
            let build = test_build(&machines, id);
            let pipes = select(&build, &request).unwrap();
            arguments(&build, &pipes).unwrap()
        };
        assert_eq!(
            args("onyx2-deskside.2-2", request(None, None)),
            [
                "-device",
                "sgi-kona,slot=io4,product=ir2,geometry=ge14-4,rm-type=rm7,rm-count=2,\
                 texture-mb=64,display=dg5-8,id=io4"
            ]
        );
        let none = request(Some("none"), None);
        assert_eq!(args("octane.1", none), ["-vga", "none"]);
        assert!(args("origin200.1", request(None, None)).is_empty());
        assert_eq!(
            args("origin200.1", request(Some("rad4"), None)),
            [
                "-device",
                "psitech-rad4,bus=pci,addr=5,product=rad4,id=pci-5"
            ]
        );
        assert_eq!(
            args("origin2000-rack.2-2-2-2", request(Some("si"), Some("io3"))),
            ["-device", "sgi-mgras,slot=io3,product=si,id=io3"]
        );
    }

    #[test]
    fn several_pipes_are_named_for_the_display_and_share_one_gpu_global() {
        let machines = test_machines();
        let rack = test_build(&machines, "onyx3400.4-4-4-4");
        let request4 = Request {
            pipes: Some(4),
            ..Default::default()
        };
        let pipes = select(&rack, &request4).unwrap();
        let args = arguments(&rack, &pipes).unwrap();
        assert_eq!(args.len(), 8);
        assert!(args[7].starts_with("sgi-kona,slot=gbrick1-pipe1-pipe,product=ir3,"));
        let gpu = |build: &Build, pipes: &[Pipe], on| host_gpu_arguments(build, pipes, on);
        assert_eq!(gpu(&rack, &pipes, true), ["-global", "sgi-kona.x-gpu=on"]);
        assert!(gpu(&rack, &pipes, false).is_empty());
        assert!(gpu(&rack, &[], true).is_empty());
        let origin = test_build(&machines, "origin200.1");
        let rad4 = select(&origin, &request(Some("rad4"), None)).unwrap();
        assert!(gpu(&origin, &rad4, true).is_empty());
    }
}
