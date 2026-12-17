package fans.irix.origami

import java.io.File
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiHostSetup
import uniffi.origami_ffi.OrigamiInstalledEngines
import uniffi.origami_ffi.OrigamiObserver
import uniffi.origami_ffi.OrigamiPlatform

/** Opens the core for this app: Android's profile, with the engine files the APK installed. */
internal fun openAndroidCore(
    libraryRoot: String,
    nativeLibraryDir: String,
    qemuDataDir: String,
    qemuReleaseDigest: String,
    cacheDir: String,
    observer: OrigamiObserver?,
    mediaCacheDir: String? = null,
): OrigamiCore {
    // Every child the core or a runner starts is started by this service, so it comes up first.
    SpawnService.ensure(File(cacheDir, "s"))
    return OrigamiCore.open(
        OrigamiHostSetup(
            OrigamiPlatform.ANDROID, libraryRoot,
            OrigamiInstalledEngines(nativeLibraryDir, qemuDataDir, qemuReleaseDigest, cacheDir, mediaCacheDir),
        ),
        observer,
    )
}
