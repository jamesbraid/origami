# Identity artwork

The SGI tube cube, shared by the native apps.

Copied unmodified from `assets/` of the irix-theme repository
(`/home/jamesb/joy/tech/irix-theme`) at commit
`202a8c0f37c165fa486f7bf40ae476efcf8bb308`:

- `cube.glb`: the mesh (quantised, 1764 vertices, 3528 triangles, no normals;
  the renderer sums face normals per vertex)
- `granite-tile.png`: the IRIX desktop granite tile, two colours, drawn
  recoloured and pixel-doubled. irix-theme's `LICENSE` says "Silicon
  Graphics' material; no licence is stated for it."

The look is a port of `irix-theme/src/elements/irix-cube-gl.js` (chrome,
studio lighting and rotation) into `crates/origami-render/src/cube.wgsl`.

## Scene photographs

`scenes/` holds the equirect images the cube reflects and `scenes.json`,
which lists them, carries each one's credit line, gives each a time of day
and local hours (`origami_cube_scene_for_time` picks the one About shows) and
the order `origami_cube_next_scene` steps through. A new scene is a
1024 by 512 WebP and a new entry; the build embeds them.

Each is a freely licensed photograph from Wikimedia Commons, cropped, laid
round the horizon and mirror-tiled over 70 degrees of latitude, with sky and
ground faded from the photograph's own top and bottom rows, in the design
pass. The Commons originals are not kept here. The credit line must be shown in the
app's acknowledgements.

| File | Photograph | Author, year, licence |
|---|---|---|
| `howe-sound.webp` | Howe Sound from Horseshoe Bay | Roy Luck, 2011, CC BY 2.0 |
| `garibaldi-lake.webp` | View towards Garibaldi Lake from Panorama Ridge | Benoit Brummer (Trougnouf), 2018, CC BY 4.0 |
| `vancouver-dusk.webp` | Vancouver from Grouse Mountain | Adam Lindsay, 2004, CC BY 2.0 |
| `horseshoe-bay-marina.webp` | Horseshoe Bay | Kay Röllig, 2016, CC BY 3.0 |
| `vancouver-coal-harbour.webp` | Vancouver skyline from Coal Harbour | Bernard Spragg, 2012, CC0 |
| `lions-gate-sunset.webp` | Lions Gate Bridge at sunset | buzzard525, 2008, CC BY 3.0 |
| `lions-gate-night.webp` | Lions Gate Bridge at night | Kenny Louie, 2008, CC BY 2.0 |
| `okanagan-dawn.webp` | Late winter sunrise on Okanagan Lake | Extemporalist, 2015, CC0 |
| `black-tusk.webp` | The Black Tusk, Garibaldi Provincial Park | Benoit Brummer (Trougnouf), 2018, CC BY 4.0 |
| `english-bay-golden.webp` | Container ships on Burrard Inlet from English Bay Beach | Isullivans, 2024, CC0 |
| `english-bay-sunset.webp` | English Bay sunset | GoToVan, 2012, CC BY 2.0 |

The newer eight were licence-checked against their Commons metadata on
2026-11-17; none is share-alike. Sources: `File:Horseshoe_Bay_(208661883).jpeg`,
`File:Vancouver_Skyline._(8069298011).jpg`,
`File:Lions_Gate_Bridge_at_sunset_-_panoramio.jpg` and
`File:Supernatural_(2419801077).jpg`; the last four are listed with their Commons pages in `scenes.json`. Each scene's `time` and local `hours`
in `scenes.json` choose it for About (dawn 05-07, day 07-16, golden 16-18, sunset 18-19, dusk 19-21,
night 21-05); `about.order` is the stepping order.

## Source credit and trademark

The model comes from `sgi-logo.3ds`, offered at
<https://www.martin-steen.de/sgi/cube.html>, which states no licence. The
maintainer decided to ship it with credit. The apps' About page says:

> SGI cube model from martin-steen.de.
> All trademarks are the property of their respective owners.

This wording is pending the maintainer's review.

From irix-theme's `LICENSE`:

> The cube mark (assets/mark.svg, assets/mark-variants.css, assets/cube.glb,
> the favicons, src/elements/irix-cube.js, src/elements/irix-cube-gl.js)
>   The SGI tube cube is a Silicon Graphics trademark. The shapes are rendered
>   by hinv-archive's art/mark tools from sgi-logo.3ds, a model offered at
>   https://www.martin-steen.de/sgi/cube.html. That page names no author and
>   states no licence, only a trademark notice. The renderer and element code
>   were written for hinv-archive; hinv-archive's art/mark/ is their source.

## Machine stills

The machine pictures are not committed. `cargo xtask stills` fetches the
hinv-stills PNG archive that `runtime.lock` pins by version, sha256 and size
(published at origami-dist.irix.fans), unpacks it and scales its views onto
each canvas, so no build needs the network at run time. The archive's views
are used as published: `front34-body` (the chassis alone, shadow-free) for the
list sizes and `front34` (with its shadow) for the card and hero, each with a
`-dark` twin that carries a keyline for dark windows. xtask picks the smallest
archive size that is not enlarged and writes into `stills/<id>/` (git-ignored):

- `20`, `34` and `72` (40, 68 and 144 pixels square) for tabs, the library
  and the machine page;
- `card` (120 by 90 pt) and `hero` (240 by 180 pt);

each as `<name>-light@2x.png` and `<name>-dark@2x.png`, which the apps pick by
appearance. The archive's `weight_scale` is not applied: the fixed squares
above already balance flat and tall machines.

`manifest.json` maps Origami topologies and products to a still and carries
each still's name and colour. A colour is the median of the body pixels
(opaque, 40th to 80th luminance percentile) of the machine's 512 pixel render.
It is not re-measured when the archive changes, so a chassis tint does not move
with the artwork. Machines the archive has no render for, such as the Onyx
3400 with InfiniteReality, have no entry and show the generic icon.

The apps show every still as it is, with no badge for hinv's review status,
which the archive's own manifest records. Several stills show a different
machine variant than the one an Origami topology selects (for example Origin
200 variants all use the tower, and Onyx 3000 uses the short rack V-brick
still), because hinv has no closer one.

| Art id | hinv name | Colour |
|---|---|---|
| `fuel` | Fuel (R14000, R16000) | `#8e3738` |
| `octane` | Octane (R10000, R12000; MXI, SI, SSI, MXE) | `#2a6574` |
| `octane2` | Octane2 (R12000, R14000; VPro V6, V8, V10, V12) | `#2e354e` |
| `o2` | O2 (R5000, R10000, R12000; first marks: cube and SiliconGraphics, O2 badge) | `#3d5a6d` |
| `indy` | Indy (R4000, R4600, R5000) | `#5e7d93` |
| `indigo2-impact` | Indigo2 IMPACT (R10000, purple) | `#7e6a76` |
| `tezro-tower` | Tezro (tower) | `#4c629c` |
| `origin200-tower` | Origin 200 (tower) | `#080e1e` |
| `origin2000-deskside` | Origin 2000 deskside | `#303953` |
| `origin2000-rack` | Origin 2000 rackmount | `#48494d` |
| `onyx2-deskside` | Onyx2 deskside | `#2c2632` |
| `onyx2-rack` | Onyx2 rackmount (InfiniteReality graphics module) | `#43424a` |
| `origin300` | Origin 300 | `#a7aaad` |
| `origin350` | Origin 350 | `#a2a4a6` |
| `onyx350` | Onyx 350 | `#a2a4a6` |
| `origin3000` | Origin 3400 | `#343638` |
| `origin3200` | Origin 3200 (short rack) | `#37383c` |
| `origin3900` | Origin 3900 | `#35373a` |
| `onyx3000` | Onyx 3200 (V-brick, short rack) | `#55595b` |
| `onyx4` | Onyx4 UltimateVision (G2 and G2N bricks) | `#a2a4a6` |
