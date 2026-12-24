//! Creating a machine's stores with QEMU's machine-init tool.

use crate::describe::launch_data;
use crate::runtime::Runtime;
use origami_machine::describe::Store;
use origami_machine::error::{Kind, Kinded};
use origami_machine::stores::StorePreparer;
use origami_machine::{assets, Build, Result};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

/// The init tool's command line for a new machine whose storage goes in
/// `state`. The tool refuses an image no store is made from and a missing one
/// it needs, before it creates anything.
pub fn init_arguments(
    build: &Build,
    boot_prom: &Path,
    io_prom: Option<&Path>,
    state: &Path,
) -> Result<Vec<OsString>> {
    let mut args: Vec<OsString> = launch_data(build)?
        .init_arguments
        .into_iter()
        .map(OsString::from)
        .collect();
    if kept_prom(build).is_none() {
        args.extend(["--boot-prom".into(), boot_prom.into()]);
    }
    if let Some(io_prom) = io_prom {
        args.extend(["--io-prom".into(), io_prom.into()]);
    }
    args.push(state.into());
    Ok(args)
}

/// The store that is the boot PROM's own image, which the init tool leaves out.
fn kept_prom(build: &Build) -> Option<&Store> {
    build.stores.iter().find(|store| store.is_prom())
}

/// Run QEMU's init tool, which writes every storage file or nothing.
pub fn create_state(tool: &Path, arguments: &[OsString]) -> Result<()> {
    let output =
        origami_machine::supervisor::output(crate::runtime::packaged_command(tool).args(arguments))
            .map_err(|error| format!("cannot run {}: {error}", tool.display()))?;
    if !output.status.success() {
        return Err(format!(
            "{} failed ({}): {}",
            tool.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    Ok(())
}

/// The boot and IO PROM images that create `build`'s storage: the files
/// given, else verified downloads of the kinds its machine list entry reads.
pub fn firmware(
    build: &Build,
    boot_prom: Option<&Path>,
    io_prom: Option<&Path>,
) -> Result<(PathBuf, Option<PathBuf>)> {
    firmware_in(build, boot_prom, io_prom, None)
}

fn firmware_in(
    build: &Build,
    boot_prom: Option<&Path>,
    io_prom: Option<&Path>,
    cache: Option<&Path>,
) -> Result<(PathBuf, Option<PathBuf>)> {
    let image = |name: &str, given: Option<&Path>, option: &str| -> Result<Option<PathBuf>> {
        if let Some(path) = given {
            return Ok(Some(path.into()));
        }
        let Some(input) = build
            .firmware
            .iter()
            .find(|input| input.name == name && input.required)
        else {
            return Ok(None);
        };
        match cache {
            Some(root) => assets::acquire_in(&input.kind, root),
            None => assets::acquire(&input.kind),
        }
        .map(Some)
        .map_err(|error| with_supply_hint(error, option))
    };
    let boot_prom = image("boot-prom", boot_prom, "--prom")?
        .ok_or_else(|| format!("{} reads no boot PROM", build.product))?;
    Ok((boot_prom, image("io-prom", io_prom, "--io-prom")?))
}

/// `error` with the option that supplies the file, keeping the kind it was raised with.
fn with_supply_hint(error: origami_machine::Error, option: &str) -> origami_machine::Error {
    let text = format!("{error}; supply {option} FILE");
    match Kinded::kind_of(error.as_ref()) {
        Some(kind) => Kinded::new(kind, text).into(),
        None => text.into(),
    }
}

/// The image a machine is to keep, refused when it is not the size of its part.
fn read_kept_prom(build: &Build, store: &Store, path: &Path) -> Result<Vec<u8>> {
    let image = fs::read(path).map_err(|error| cannot_read(path, &error))?;
    if image.len() as u64 != store.size {
        return Err(format!(
            "{} is {} bytes, and the PROM of {} is {}",
            path.display(),
            image.len(),
            build.product,
            store.size
        )
        .into());
    }
    Ok(image)
}

fn cannot_read(path: &Path, error: &std::io::Error) -> origami_machine::Error {
    let text = format!("cannot read PROM image {}: {error}", path.display());
    Kinded::new(Kind::NotFound, text).into()
}

/// The 256-byte update header that opens an O2 PROM media image, which the
/// flash does not hold. It starts with the bytes `PROM`.
const O2_UPDATE_HEADER: usize = 256;

/// The O2's init tool takes its boot PROM as the flash array's own bytes,
/// but the published image is the media file: an update header, then the
/// code, ending short of the 512 KiB part. The board holds the code from
/// the start of the flash, and erased flash reads 0xFF, which is also the
/// pad byte the machine's `rom-image` loading uses. So the tool gets a copy
/// without the header, padded. Other machines' images are decoded by the
/// tool and pass through.
fn flash_image_boot_prom(build: &Build, boot_prom: &Path) -> Result<Option<tempfile::TempPath>> {
    let raw = build
        .firmware
        .iter()
        .any(|input| input.name == "boot-prom" && input.kind == "ip32-prom");
    let Some(flash) = build
        .stores
        .iter()
        .find(|item| raw && item.initial == "boot-prom")
    else {
        return Ok(None);
    };
    let mut image = fs::read(boot_prom).map_err(|error| cannot_read(boot_prom, &error))?;
    if image.starts_with(b"PROM") && image.len() > O2_UPDATE_HEADER {
        image.drain(..O2_UPDATE_HEADER);
    }
    if image.len() as u64 > flash.size {
        // The tool names the size it wants.
        return Ok(None);
    }
    image.resize(flash.size as usize, 0xff);
    let mut file = tempfile::NamedTempFile::new()?;
    std::io::Write::write_all(&mut file, &image)?;
    // Close the write handle so the init tool can open the file on Windows.
    Ok(Some(file.into_temp_path()))
}

/// QEMU's machine-init tool at `path`.
pub struct InitTool<'a>(pub &'a Path);

impl StorePreparer for InitTool<'_> {
    fn firmware(
        &self,
        build: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<(PathBuf, Option<PathBuf>)> {
        firmware(build, boot_prom, io_prom)
    }

    fn stage_boot_prom(
        &self,
        build: &Build,
        boot_prom: &Path,
    ) -> Result<Option<tempfile::TempPath>> {
        flash_image_boot_prom(build, boot_prom)
    }

    fn create_stores(
        &self,
        build: &Build,
        boot_prom: &Path,
        io_prom: Option<&Path>,
        state: &Path,
    ) -> Result<()> {
        let kept = kept_prom(build);
        let image = match kept {
            Some(store) => read_kept_prom(build, store, boot_prom)?,
            None => vec![],
        };
        create_state(self.0, &init_arguments(build, boot_prom, io_prom, state)?)?;
        if let Some(store) = kept {
            fs::write(state.join(format!("{}.raw", store.property())), image)?;
        }
        // The tool names each file after the property the store goes in.
        // One may take the name another has, so none gets its own at once.
        let new = |store: &Store| state.join(format!("{}.new", store.file()));
        for store in &build.stores {
            fs::rename(state.join(format!("{}.raw", store.property())), new(store))?;
        }
        for store in &build.stores {
            fs::rename(new(store), state.join(store.file()))?;
        }
        Ok(())
    }
}

impl StorePreparer for Runtime {
    fn firmware(
        &self,
        build: &Build,
        boot_prom: Option<&Path>,
        io_prom: Option<&Path>,
    ) -> Result<(PathBuf, Option<PathBuf>)> {
        firmware_in(build, boot_prom, io_prom, self.cache_dir())
    }

    fn stage_boot_prom(
        &self,
        build: &Build,
        boot_prom: &Path,
    ) -> Result<Option<tempfile::TempPath>> {
        flash_image_boot_prom(build, boot_prom)
    }

    fn create_stores(
        &self,
        build: &Build,
        boot_prom: &Path,
        io_prom: Option<&Path>,
        state: &Path,
    ) -> Result<()> {
        InitTool(&self.machine_init()).create_stores(build, boot_prom, io_prom, state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_supply_hint_keeps_the_kind_the_error_was_raised_with() {
        let offline: origami_machine::Error =
            Kinded::new(Kind::MissingFirmware, "cannot acquire PROM p.bin").into();
        let hinted = with_supply_hint(offline, "--prom");
        assert_eq!(
            hinted.to_string(),
            "cannot acquire PROM p.bin; supply --prom FILE"
        );
        assert_eq!(
            Kinded::kind_of(hinted.as_ref()),
            Some(Kind::MissingFirmware)
        );
        let plain = with_supply_hint("no manifest".into(), "--prom");
        assert_eq!(Kinded::kind_of(plain.as_ref()), None);
    }

    #[test]
    fn an_unreadable_prom_image_is_not_found_by_kind() {
        let machines = crate::test_machines();
        let o2 = &origami_machine::preset(&machines, "o2").unwrap();
        let error = flash_image_boot_prom(o2, Path::new("/no/such/prom")).unwrap_err();
        assert_eq!(Kinded::kind_of(error.as_ref()), Some(Kind::NotFound));
    }

    #[test]
    fn the_o2_flash_image_drops_the_media_header_and_pads_with_ff() {
        let machines = crate::test_machines();
        let o2 = &origami_machine::preset(&machines, "o2").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let media = dir.path().join("media.image");
        let mut bytes = b"PROM".to_vec();
        bytes.resize(O2_UPDATE_HEADER, 0);
        bytes.extend_from_slice(&[1, 2, 3]);
        fs::write(&media, &bytes).unwrap();
        let padded = flash_image_boot_prom(o2, &media).unwrap().unwrap();
        let flash = fs::read(&padded).unwrap();
        assert_eq!(flash.len(), 512 * 1024);
        assert_eq!(flash[..3], [1, 2, 3]);
        assert!(flash[3..].iter().all(|&byte| byte == 0xff));
        // An image without the header is only padded.
        fs::write(&media, [9u8, 8]).unwrap();
        let flash = fs::read(flash_image_boot_prom(o2, &media).unwrap().unwrap()).unwrap();
        assert_eq!(flash[..2], [9, 8]);
        // One that overfills the flash is left for the init tool to refuse.
        fs::write(&media, vec![0u8; 512 * 1024 + 1]).unwrap();
        assert!(flash_image_boot_prom(o2, &media).unwrap().is_none());
        // Other machines' images pass through.
        let fuel = &origami_machine::preset(&machines, "fuel-1").unwrap();
        assert!(flash_image_boot_prom(fuel, &media).unwrap().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_prom_read_at_each_start_is_kept_beside_the_stores_the_tool_makes() {
        let machines = crate::test_machines();
        let indigo = &crate::test_build(&machines, "indigo.1.r3000a-33-0m");
        let root = tempfile::tempdir().unwrap();
        let tool = crate::test_support::init_tool(root.path());
        let prom = root.path().join("prom.bin");
        let state = root.path().join("state");
        let create = || InitTool(&tool).create_stores(indigo, &prom, None, &state);

        fs::write(&prom, [7; 512]).unwrap();
        let error = create().unwrap_err().to_string();
        assert!(
            error.contains("is 512 bytes, and the PROM of indigo is 262144"),
            "{error}"
        );
        assert!(!state.exists());

        fs::write(&prom, [7; 262144]).unwrap();
        create().unwrap();
        assert_eq!(fs::read(state.join("boot-prom.raw")).unwrap(), [7; 262144]);
        assert_eq!(fs::read(state.join("nvram0.raw")).unwrap(), [0; 256]);
        let args = fs::read_to_string(format!("{}.args", tool.display())).unwrap();
        assert!(!args.contains("--boot-prom"), "{args}");
    }

    #[cfg(unix)]
    #[test]
    fn the_init_tool_is_given_the_machine_options_and_writes_every_store() {
        let machines = crate::test_machines();
        let offer = &origami_machine::preset(&machines, "origin200-1").unwrap();
        let root = tempfile::tempdir().unwrap();
        let tool = crate::test_support::init_tool(root.path());
        let prom = root.path().join("prom.img");
        let state = root.path().join("state");
        InitTool(&tool)
            .create_stores(offer, &prom, None, &state)
            .unwrap();
        for item in &offer.stores {
            let file = state.join(item.file());
            assert_eq!(fs::metadata(file).unwrap().len(), item.size);
        }
        let args = fs::read_to_string(format!("{}.args", tool.display())).unwrap();
        assert!(
            args.starts_with(
                "--machine\norigin200,processor=r10000-180mhz-1mb,nodes=1,population=1\n--smp\n1\n"
            ),
            "{args}"
        );
        // A listed machine's files are named by module, which the tool does not know.
        let mut builds = machines.builds.iter();
        let listed = builds.find(|b| b.listed && b.product == "origin3400");
        let state = root.path().join("listed");
        let tool_of = InitTool(&tool);
        tool_of
            .create_stores(listed.unwrap(), &prom, None, &state)
            .unwrap();
        assert!(state.join("001c04-node0-flash.raw").is_file());
        assert!(!state.join("node1-flash.raw").exists());
        // A tool that is not there is named in the error.
        let missing = root.path().join("absent");
        let error = InitTool(&missing)
            .create_stores(offer, &prom, None, &root.path().join("other"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("cannot run"), "{error}");
    }
}
