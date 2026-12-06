//! `cargo xtask stills`: the apps' machine pictures, picked from the pinned
//! hinv-stills archive and scaled into `resources/identity/stills/<id>/`
//! (git-ignored). The archive's PNG views are used as published, light and dark.

use crate::archive::{self, Result};
use crate::lock::Lock;
use crate::{root, target_dir};
use image::{codecs::png, imageops, ImageEncoder, RgbaImage};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// File stem, canvas in pixels (2x of the points the apps draw), the share of
/// the canvas a machine may fill, and the archive view: `front34-body` is the
/// chassis alone for the list sizes, `front34` keeps the shadow for the card
/// and hero. Each has a `-dark` twin with a keyline for dark windows.
const CANVASES: [(&str, u32, u32, f64, &str); 5] = [
    ("20", 40, 40, 0.96, "front34-body"),
    ("34", 68, 68, 0.96, "front34-body"),
    ("72", 144, 144, 0.96, "front34-body"),
    ("card", 240, 180, 0.92, "front34"),
    ("hero", 480, 360, 0.92, "front34"),
];
const SIZES: [u32; 3] = [128, 256, 512];

/// When set, keep the pictures already in place instead of scaling them again, so
/// the two macOS builds can ship one copy (scaling rounds differently on each).
const PREBUILT: &str = "ORIGAMI_STILLS_PREBUILT";

pub fn run() -> Result<()> {
    let out = root().join("resources/identity/stills");
    let committed: Value = serde_json::from_slice(&fs::read(out.join("manifest.json"))?)?;
    let ids: Vec<&str> = committed["stills"]
        .as_object()
        .ok_or("the stills manifest has no stills")?
        .keys()
        .map(String::as_str)
        .collect();
    if std::env::var_os(PREBUILT).is_some() {
        return check_prebuilt(&ids, &out);
    }
    let lock = Lock::read(&root().join("runtime.lock"))?;
    let file = archive::fetch(
        &lock.stills.url,
        &lock.stills.sha256,
        &target_dir().join("runtime/downloads"),
    )?;
    if fs::metadata(&file)?.len() != lock.stills.bytes {
        return Err(format!("{}: not {} bytes", lock.stills.url, lock.stills.bytes).into());
    }
    let unpacked = target_dir().join("stills").join(&lock.stills.version);
    archive::unpack(&file, &unpacked)?;
    render(&unpacked, &ids, &out)
}

/// Fails unless every canvas of every machine in `ids` is already under `out`.
fn check_prebuilt(ids: &[&str], out: &Path) -> Result<()> {
    for id in ids {
        for (stem, ..) in CANVASES {
            for mode in ["light", "dark"] {
                let file = out.join(id).join(format!("{stem}-{mode}@2x.png"));
                if !file.is_file() {
                    return Err(
                        format!("{PREBUILT} is set but {} is missing", file.display()).into(),
                    );
                }
            }
        }
    }
    Ok(())
}

/// Writes every canvas, light and dark, of every machine in `ids` under `out`.
fn render(archive: &Path, ids: &[&str], out: &Path) -> Result<()> {
    let manifest: Value = serde_json::from_slice(&fs::read(archive.join("manifest.json"))?)?;
    for id in ids {
        if manifest[id]["rendered"] != true {
            return Err(format!("the stills archive has no render of {id}").into());
        }
        for (stem, w, h, fit, view) in CANVASES {
            // The smallest size that is not enlarged, so a keyline stays as sharp as published.
            let size = SIZES
                .into_iter()
                .find(|s| f64::from(*s) >= f64::from(w.max(h)) * fit)
                .unwrap_or(512);
            for (mode, view) in [
                ("light", view.to_string()),
                ("dark", format!("{view}-dark")),
            ] {
                let file = manifest[id]["files"][&view][size.to_string()]
                    .as_str()
                    .ok_or_else(|| format!("{id} has no {view} at {size}"))?;
                let picture = image::open(archive.join(file))?.to_rgba8();
                let (pw, ph) = contained(picture.dimensions(), (w, h), fit);
                let picture = scaled(&picture, pw, ph);
                // Machines of every height stand on one line, as far from the bottom as a full-height one is.
                let margin = (f64::from(h) * (1.0 - fit) / 2.0).round() as u32;
                let mut canvas = RgbaImage::new(w, h);
                let (x, y) = (i64::from((w - pw) / 2), i64::from(h - ph - margin));
                imageops::replace(&mut canvas, &picture, x, y);
                write(&out.join(id).join(format!("{stem}-{mode}@2x.png")), &canvas)?;
            }
        }
    }
    Ok(())
}

/// The size of a picture contained in `fit` of a canvas, as large as that allows.
fn contained(picture: (u32, u32), canvas: (u32, u32), fit: f64) -> (u32, u32) {
    let s = (f64::from(canvas.0) * fit / f64::from(picture.0))
        .min(f64::from(canvas.1) * fit / f64::from(picture.1));
    (
        (f64::from(picture.0) * s).round().max(1.0) as u32,
        (f64::from(picture.1) * s).round().max(1.0) as u32,
    )
}

/// Lanczos scaling of premultiplied colour, so the clear edge adds no dark fringe.
fn scaled(source: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    let mut premultiplied = source.clone();
    for p in premultiplied.pixels_mut() {
        let a = u32::from(p[3]);
        for c in &mut p.0[..3] {
            *c = ((u32::from(*c) * a + 127) / 255) as u8;
        }
    }
    let mut out = imageops::resize(&premultiplied, w, h, imageops::FilterType::Lanczos3);
    for p in out.pixels_mut() {
        let a = u32::from(p[3]);
        for c in &mut p.0[..3] {
            *c = (u32::from(*c) * 255 + a / 2)
                .checked_div(a)
                .map_or(0, |v| v.min(255)) as u8;
        }
    }
    out
}

/// Writes `image` as PNG unless the file already holds it, so a rebuild that
/// changes nothing leaves the files, and what embeds them, alone.
fn write(path: &Path, image: &RgbaImage) -> Result<()> {
    let mut bytes = Vec::new();
    png::PngEncoder::new_with_quality(
        &mut bytes,
        png::CompressionType::Best,
        png::FilterType::Adaptive,
    )
    .write_image(
        image,
        image.width(),
        image.height(),
        image::ExtendedColorType::Rgba8,
    )?;
    if fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_contained_in_its_share_of_the_canvas() {
        assert_eq!(contained((512, 256), (480, 360), 0.92), (442, 221));
        assert_eq!(contained((100, 200), (40, 40), 0.96), (19, 38));
    }

    #[test]
    fn prebuilt_stills_are_used_only_when_every_canvas_is_there() {
        let dir = std::env::temp_dir().join(format!("xtask-prebuilt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let missing = check_prebuilt(&["box"], &dir).unwrap_err().to_string();
        assert!(missing.contains("20-light@2x.png"), "{missing}");
        for (stem, ..) in CANVASES {
            for mode in ["light", "dark"] {
                let file = dir.join(format!("box/{stem}-{mode}@2x.png"));
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, b"").unwrap();
            }
        }
        check_prebuilt(&["box"], &dir).unwrap();
        fs::remove_file(dir.join("box/hero-dark@2x.png")).unwrap();
        assert!(check_prebuilt(&["box"], &dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_canvas_is_written_light_and_dark_to_size() {
        let dir = std::env::temp_dir().join(format!("xtask-stills-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (archive, out) = (dir.join("archive"), dir.join("out"));
        fs::create_dir_all(archive.join("box")).unwrap();
        let mut files = serde_json::Map::new();
        let views = [
            ("front34", 200),
            ("front34-body", 150),
            ("front34-dark", 100),
            ("front34-body-dark", 50),
        ];
        for (view, shade) in views {
            let mut sizes = serde_json::Map::new();
            for size in SIZES {
                let name = format!("box/{view}-{size}.png");
                RgbaImage::from_pixel(size, size / 2, image::Rgba([shade, 30, 30, 255]))
                    .save(archive.join(&name))
                    .unwrap();
                sizes.insert(size.to_string(), name.into());
            }
            files.insert(view.into(), sizes.into());
        }
        let manifest = serde_json::json!({"box": {"rendered": true, "files": files}});
        fs::write(archive.join("manifest.json"), manifest.to_string()).unwrap();
        render(&archive, &["box"], &out).unwrap();
        for (stem, w, h, _, _) in CANVASES {
            for mode in ["light", "dark"] {
                let path = out.join(format!("box/{stem}-{mode}@2x.png"));
                let png = image::open(path).unwrap().to_rgba8();
                assert_eq!(png.dimensions(), (w, h), "{stem} {mode}");
                assert_eq!(png.get_pixel(0, 0)[3], 0, "{stem} {mode}");
            }
        }
        // The dark list picture comes from the dark body view.
        let dark = image::open(out.join("box/34-dark@2x.png"))
            .unwrap()
            .to_rgba8();
        assert_eq!(dark.get_pixel(34, 40)[0], 50);
        fs::remove_dir_all(dir).unwrap();
    }
}
