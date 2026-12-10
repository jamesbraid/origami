# Android notices the generator cannot make

`cargo xtask dist --app --platform android-arm64` builds the Android notices the way every
package's are made: the command-line tool's notices, the app's Rust crates for
`aarch64-linux-android` (crates that ship no licence file are listed with the licence they
name), the Maven libraries `app/gradle.lockfile` locks for the release with the licences
their POMs declare, and the CHD licences in the QEMU archive's `licenses/`. It points
`ORIGAMI_NOTICES` at the result when it builds the JNI library, so the Licences screen shows it.

`QEMU-DIRECT-CHD.txt` holds the texts of the libraries Android QEMU bundles for CHD images
(MAME's MD5, LZMA, libFLAC, utf8proc, Zstandard) that the archive does not carry. Delete it
once the QEMU build ships them in `licenses/`.
