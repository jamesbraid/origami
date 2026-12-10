# Supplemental Android runtime licence texts

`cargo xtask dist --app --platform android-arm64` builds the Android notices
the way every package's are made: the command-line tool's notices, the
app's Rust crates for `aarch64-linux-android`, and the Maven libraries
`app/gradle.lockfile` locks for the release, with the licences their POMs
declare. It appends the two files here and points `ORIGAMI_NOTICES` at the
result when it builds the JNI library, so the Licences screen shows it.

`RUNTIME-SUPPLEMENT.txt` supplies texts for dependencies whose published
packages omit a standalone licence file. Each Rust registry entry in
`RUNTIME-SUPPLEMENT.provenance.json` records the SHA-256 of the locked crate
archive and the upstream revision from that archive's package metadata.
Each qapi entry records its locked Git revision. Both Kotlin runtime entries
use the commit that the v2.2.10 release tag resolves to.

`QEMU-DIRECT-CHD.txt` carries the notices for libchdman-rs 0.289.5 and its
bundled libraries in Android QEMU. Iris uses its own libchdman-rs version,
which keeps its separate entries.
