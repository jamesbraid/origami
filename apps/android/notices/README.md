# Supplemental Android runtime licence texts

`RUNTIME-SUPPLEMENT.txt` supplies texts for dependencies whose published
packages omit a standalone licence file. Use it with the Android release
notice inventory, including the Rust notices generated from the exact
Cargo lock and the Maven runtime POM declarations. The supplement does
not replace the base Origami, engine, native library, or dependency
notices.

To include these texts in the app's Licences screen, append the supplement
as a separate section to the complete release notices and point
`ORIGAMI_NOTICES` at that combined file when building `origami-ffi`.
The notice parser reads the heading and component names in the supplement
as written.

Each Rust registry entry records the SHA-256 of the locked crate archive
and the upstream revision from that archive's package metadata. Each
qapi entry records its locked Git revision. Both Kotlin runtime entries
use the commit that the v2.2.10 release tag resolves to. The provenance
lists the fixed upstream paths and hashes of the original license files.
Kotlin's separate NOTICE identifies the compiler distribution and is
outside this runtime inventory.

## Direct CHD in Android QEMU

`QEMU-DIRECT-CHD.txt` carries the notices for libchdman-rs 0.289.5 and
its bundled libraries in Android QEMU. The corresponding-source bundle
contains the original texts. Iris uses its own libchdman-rs version,
which retains its separate entries in the Android runtime inventory.

The complete `notices.txt` in `android-qemu-direct-chd-notices-20261203`
matches `release-inputs.lock`. It updates the QEMU revision and manifest
intro from `runtime.lock` and appends this section to the previous
combined Android notices. The source SHA-256 list records each licence
and source header used. Embed the complete file when building JNI and
include the same bytes in the release artifacts.
