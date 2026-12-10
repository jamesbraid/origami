//! `cargo xtask icons [--check]`: the Android launcher icon's adaptive layers,
//! as vector drawables made from the app icon's SVG.

use crate::archive::Result;
use std::fs;
use std::path::Path;

const SVG: &str = "resources/linux/icons/hicolor/scalable/apps/fans.irix.Origami.svg";
const RES: &str = "apps/android/app/src/main/res";
/// The SVG's 100-unit square, in dp of the 108 dp adaptive canvas. Its pins
/// span 82 units, so they stay inside the 66 dp circle every mask keeps.
const SCALE: f64 = 0.68;
const HEADER: &str = "<!-- generated from resources/linux/icons/hicolor/scalable/apps/fans.irix.Origami.svg by `cargo xtask icons`; do not edit. -->\n";

struct Shape {
    path: String,
    fill: Option<String>,
    stroke: Option<(String, String)>,
    /// Part of the chip's body, which the one-colour layer leaves out.
    body: bool,
}

fn attr<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    let start = element.find(&format!(" {name}=\""))? + name.len() + 3;
    element[start..].split('"').next()
}

fn number(element: &str, name: &str) -> Result<f64> {
    let value = attr(element, name).unwrap_or("0");
    value
        .parse()
        .map_err(|_| format!("{name}=\"{value}\" is not a number").into())
}

/// `#rrggbb` or `rgba(r,g,b,a)` as Android's `#AARRGGBB`.
fn colour(value: &str) -> Result<String> {
    if let Some(hex) = value.strip_prefix('#').filter(|h| h.len() == 6) {
        return Ok(format!("#FF{}", hex.to_uppercase()));
    }
    let parts: Vec<f64> = value
        .strip_prefix("rgba(")
        .and_then(|v| v.strip_suffix(')'))
        .ok_or_else(|| format!("unsupported colour {value}"))?
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| format!("unsupported colour {value}"))?;
    let [r, g, b, a] = parts[..] else {
        return Err(format!("unsupported colour {value}").into());
    };
    Ok(format!(
        "#{:02X}{:02X}{:02X}{:02X}",
        (a * 255.0).round() as u8,
        r as u8,
        g as u8,
        b as u8
    ))
}

/// A rectangle, with its corner radius, as path data.
fn rect(x: f64, y: f64, w: f64, h: f64, r: f64) -> String {
    if r == 0.0 {
        return format!("M{x},{y}h{w}v{h}h{}z", -w);
    }
    let (iw, ih) = (w - 2.0 * r, h - 2.0 * r);
    format!(
        "M{},{y}h{iw}a{r},{r} 0 0 1 {r},{r}v{ih}a{r},{r} 0 0 1 {},{r}h{}a{r},{r} 0 0 1 {},{}v{}a{r},{r} 0 0 1 {r},{}z",
        x + r,
        -r,
        -iw,
        -r,
        -r,
        -ih,
        -r
    )
}

/// The SVG's background gradient stops and its other shapes.
fn parse(svg: &str) -> Result<(Vec<String>, Vec<Shape>)> {
    let mut stops = Vec::new();
    let mut shapes = Vec::new();
    for element in svg.split('<').skip(1) {
        let element = element.trim_end_matches(['>', '/']);
        let kind = element.split([' ', '/']).next().unwrap_or_default();
        let fill = attr(element, "fill");
        let paint = |fill: Option<&str>| -> Result<Option<String>> {
            match fill {
                None | Some("none") => Ok(None),
                Some(f) => colour(f).map(Some),
            }
        };
        let stroke = match attr(element, "stroke") {
            Some(s) => Some((
                colour(s)?,
                attr(element, "stroke-width").unwrap_or("1").to_string(),
            )),
            None => None,
        };
        let shape = match kind {
            "stop" => {
                stops.push(colour(
                    attr(element, "stop-color").ok_or("a stop has no colour")?,
                )?);
                continue;
            }
            // The full-size gradient square is the background layer.
            "rect" if fill.is_some_and(|f| f.starts_with("url(")) => continue,
            "rect" => {
                let w = number(element, "width")?;
                Shape {
                    path: rect(
                        number(element, "x")?,
                        number(element, "y")?,
                        w,
                        number(element, "height")?,
                        number(element, "rx")?,
                    ),
                    fill: paint(fill)?,
                    stroke,
                    body: w > 50.0,
                }
            }
            "polygon" => {
                let points = attr(element, "points").ok_or("a polygon has no points")?;
                Shape {
                    path: format!("M{}z", points.split(' ').collect::<Vec<_>>().join(" L")),
                    fill: paint(fill)?,
                    stroke,
                    body: false,
                }
            }
            "path" => Shape {
                path: attr(element, "d").ok_or("a path has no d")?.to_string(),
                fill: paint(fill)?,
                stroke,
                body: false,
            },
            "svg" | "defs" | "linearGradient" | "" => continue,
            other => return Err(format!("{SVG}: unsupported element <{other}>").into()),
        };
        shapes.push(shape);
    }
    if stops.len() != 2 {
        return Err(format!("{SVG}: expected a two-stop background gradient").into());
    }
    Ok((stops, shapes))
}

fn vector(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{HEADER}<vector xmlns:android=\"http://schemas.android.com/apk/res/android\"\n    xmlns:aapt=\"http://schemas.android.com/aapt\"\n    android:width=\"108dp\" android:height=\"108dp\"\n    android:viewportWidth=\"108\" android:viewportHeight=\"108\">\n{body}</vector>\n"
    )
}

fn layer(
    shapes: &[Shape],
    paint: impl Fn(&Shape) -> (Option<String>, Option<(String, String)>),
) -> String {
    let offset = 54.0 - 50.0 * SCALE;
    let mut body = format!(
        "    <group android:translateX=\"{offset}\" android:translateY=\"{offset}\" android:scaleX=\"{SCALE}\" android:scaleY=\"{SCALE}\">\n"
    );
    for shape in shapes {
        let (fill, stroke) = paint(shape);
        if fill.is_none() && stroke.is_none() {
            continue;
        }
        body.push_str(&format!(
            "        <path android:pathData=\"{}\"",
            shape.path
        ));
        if let Some(fill) = fill {
            body.push_str(&format!(" android:fillColor=\"{fill}\""));
        }
        if let Some((colour, width)) = stroke {
            body.push_str(&format!(
                " android:strokeColor=\"{colour}\" android:strokeWidth=\"{width}\" android:strokeLineJoin=\"round\""
            ));
        }
        body.push_str("/>\n");
    }
    body.push_str("    </group>\n");
    vector(&body)
}

/// The one-colour layer for themed icons, which Android tints by alpha: the
/// pins, the cube shaded by each face's brightness, and its outline.
fn monochrome(shape: &Shape) -> (Option<String>, Option<(String, String)>) {
    if shape.body {
        return (None, None);
    }
    let fill = shape.fill.as_ref().map(|f| {
        let channel = |i: usize| u8::from_str_radix(&f[i..i + 2], 16).unwrap_or(0) as f64 / 255.0;
        let light = 0.2126 * channel(3) + 0.7152 * channel(5) + 0.0722 * channel(7);
        format!(
            "#{:02X}FFFFFF",
            ((0.35 + 0.65 * light) * 255.0).round() as u8
        )
    });
    let stroke = match (&shape.fill, &shape.stroke) {
        (None, Some((_, width))) => Some(("#FFFFFFFF".to_string(), width.clone())),
        _ => None,
    };
    (fill, stroke)
}

pub fn render(svg: &str) -> Result<Vec<(String, String)>> {
    let (stops, shapes) = parse(svg)?;
    let background = vector(&format!(
        "    <path android:pathData=\"M0,0h108v108h-108z\">\n        <aapt:attr name=\"android:fillColor\">\n            <gradient android:type=\"linear\" android:startX=\"0\" android:startY=\"0\" android:endX=\"0\" android:endY=\"108\">\n                <item android:offset=\"0\" android:color=\"{}\"/>\n                <item android:offset=\"1\" android:color=\"{}\"/>\n            </gradient>\n        </aapt:attr>\n    </path>\n",
        stops[0], stops[1]
    ));
    let adaptive = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{HEADER}<adaptive-icon xmlns:android=\"http://schemas.android.com/apk/res/android\">\n    <background android:drawable=\"@drawable/ic_launcher_background\"/>\n    <foreground android:drawable=\"@drawable/ic_launcher_foreground\"/>\n    <monochrome android:drawable=\"@drawable/ic_launcher_monochrome\"/>\n</adaptive-icon>\n"
    );
    Ok(vec![
        (
            format!("{RES}/drawable/ic_launcher_background.xml"),
            background,
        ),
        (
            format!("{RES}/drawable/ic_launcher_foreground.xml"),
            layer(&shapes, |s| (s.fill.clone(), s.stroke.clone())),
        ),
        (
            format!("{RES}/drawable/ic_launcher_monochrome.xml"),
            layer(&shapes, monochrome),
        ),
        (
            format!("{RES}/mipmap-anydpi/ic_launcher.xml"),
            adaptive.clone(),
        ),
        (
            format!("{RES}/mipmap-anydpi/ic_launcher_round.xml"),
            adaptive,
        ),
    ])
}

pub fn run(root: &Path, check: bool) -> Result<()> {
    let mut stale = Vec::new();
    for (rel, text) in render(&fs::read_to_string(root.join(SVG))?)? {
        let path = root.join(&rel);
        if fs::read_to_string(&path).is_ok_and(|old| old == text) {
            continue;
        }
        if check {
            stale.push(rel);
        } else {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, text)?;
        }
    }
    if stale.is_empty() {
        Ok(())
    } else {
        Err(format!("stale, run `cargo xtask icons`: {stale:?}").into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = r##"<svg viewBox="0 0 100 100"><defs><linearGradient id="g"><stop offset="0" stop-color="#2a2550"/><stop offset="1" stop-color="#100e22"/></linearGradient></defs><rect width="100" height="100" rx="22" fill="url(#g)"/><rect x="16" y="16" width="68" height="68" rx="6" fill="#33353d"/><rect x="24.4" y="9" width="3.2" height="9" rx=".6" fill="#b9a36a"/><polygon points="50,25 57,29 50,33" fill="#ffffff" stroke="rgba(255,255,255,.35)" stroke-width=".3"/><path d="M50 25L71 37Z" fill="none" stroke="rgba(255,255,255,.8)" stroke-width=".7"/></svg>"##;

    fn file<'a>(out: &'a [(String, String)], name: &str) -> &'a str {
        &out.iter().find(|(p, _)| p.ends_with(name)).unwrap().1
    }

    #[test]
    fn the_gradient_square_becomes_the_background_layer() {
        let out = render(FIXTURE).unwrap();
        let background = file(&out, "ic_launcher_background.xml");
        assert!(
            background.contains("android:color=\"#FF2A2550\"") && background.contains("#FF100E22")
        );
        assert!(!file(&out, "ic_launcher_foreground.xml").contains("M0,22"));
        assert_eq!(
            file(&out, "ic_launcher_foreground.xml")
                .matches("<path")
                .count(),
            4
        );
    }

    #[test]
    fn the_monochrome_layer_drops_the_body_and_shades_by_alpha() {
        let out = render(FIXTURE).unwrap();
        let mono = file(&out, "ic_launcher_monochrome.xml");
        assert_eq!(mono.matches("<path").count(), 3, "{mono}");
        assert!(mono.contains("android:fillColor=\"#FFFFFFFF\""), "{mono}");
        assert!(
            mono.contains("android:strokeColor=\"#FFFFFFFF\" android:strokeWidth=\".7\""),
            "{mono}"
        );
    }

    #[test]
    fn colours_and_rounded_rectangles() {
        assert_eq!(colour("rgba(255,255,255,.35)").unwrap(), "#59FFFFFF");
        assert_eq!(colour("#b9a36a").unwrap(), "#FFB9A36A");
        assert_eq!(rect(1.0, 2.0, 10.0, 6.0, 0.0), "M1,2h10v6h-10z");
        assert!(rect(0.0, 0.0, 10.0, 10.0, 2.0).starts_with("M2,0h6a2,2 0 0 1 2,2v6"));
    }

    #[test]
    fn refuses_elements_it_cannot_draw() {
        let svg = FIXTURE.replace("<path", "<circle");
        assert!(render(&svg).unwrap_err().to_string().contains("<circle>"));
    }

    #[test]
    fn the_committed_layers_match_the_svg() {
        run(&crate::root(), true).unwrap();
    }
}
