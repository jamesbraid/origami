package fans.irix.origami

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
): OrigamiCore = OrigamiCore.open(
    OrigamiHostSetup(
        OrigamiPlatform.ANDROID, libraryRoot,
        OrigamiInstalledEngines(nativeLibraryDir, qemuDataDir, qemuReleaseDigest, cacheDir, mediaCacheDir),
    ),
    observer,
)
