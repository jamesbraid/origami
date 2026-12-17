plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

// `cargo xtask dist` passes the version and the versionCode it derives from it.
val selectedVersionName = providers.environmentVariable("ORIGAMI_VERSION")
    .map(String::trim)
    .filter(String::isNotEmpty)
    .orElse("unknown")

val selectedVersionCode = providers.environmentVariable("ORIGAMI_VERSION_CODE").map { value ->
    value.toIntOrNull()?.takeIf { it > 0 } ?: throw GradleException("ORIGAMI_VERSION_CODE must be a positive integer")
}.orElse(1)

val previewBuild = providers.gradleProperty("origamiPreview").map { value ->
    value.toBooleanStrictOrNull() ?: throw GradleException("origamiPreview must be true or false")
}.orElse(false)

// `cargo xtask dist --debug` passes this. A bare debug build keeps the release package, which
// the instrumented tests and ci/release-boot.sh run against, and packages x86_64 for the emulator.
val debugApp = providers.gradleProperty("origamiDebugApp").map { value ->
    value.toBooleanStrictOrNull() ?: throw GradleException("origamiDebugApp must be true or false")
}.orElse(false)

android {
    namespace = "fans.irix.origami"
    compileSdk = 37
    buildToolsVersion = "37.0.0"
    defaultConfig {
        applicationId = if (previewBuild.get()) "fans.irix.origami.preview" else "fans.irix.origami"
        manifestPlaceholders["origamiAppLabel"] = if (previewBuild.get()) "Origami Preview" else "Origami"
        minSdk = 30
        targetSdk = 37
        versionCode = selectedVersionCode.get()
        versionName = selectedVersionName.get()
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }
    signingConfigs {
        // The checked-in debug key (apps/android/debug.keystore) is public and never signs a release; it
        // lets debug builds from any machine update each other, which a per-machine key cannot.
        create("origamiDebug") {
            storeFile = rootProject.file("debug.keystore")
            storePassword = "android"
            keyAlias = "androiddebugkey"
            keyPassword = "android"
        }
    }
    buildTypes {
        debug {
            if (debugApp.get()) {
                // Installs beside a release and updates over itself, whoever built it.
                signingConfig = signingConfigs.getByName("origamiDebug")
                applicationIdSuffix = ".debug"
                manifestPlaceholders["origamiAppLabel"] = if (previewBuild.get()) "Origami Preview (debug)" else "Origami (debug)"
                ndk { abiFilters += "arm64-v8a" }
            } else {
                ndk { abiFilters += "x86_64" }
            }
        }
        release { ndk { abiFilters += "arm64-v8a" } }
    }
    if (previewBuild.get()) {
        dependenciesInfo { includeInApk = false }
    }
    packaging {
        jniLibs {
            useLegacyPackaging = true
            keepDebugSymbols.addAll(listOf(
                "**/libc++_shared.so",
                "**/libqemu-system-mips64.so",
                "**/libqemu-img.so",
                "**/libqemu-sgi-machine-init.so",
            ))
        }
    }
    buildFeatures { compose = true }
    // The Compose runtime calls android.os.Trace, which the JVM tests' android.jar stubs would throw from.
    testOptions { unitTests.isReturnDefaultValues = true }
    providers.gradleProperty("origamiArtifacts").orNull?.let { root ->
        sourceSets["main"].kotlin.directories += "$root/kotlin"
        sourceSets["main"].jniLibs.srcDir("$root/jniLibs")
        sourceSets["main"].assets.srcDir("$root/assets")
    }
    // Native libraries only a device test loads, such as the spawn benchmark's; the test APK has
    // its own ABI, so this belongs with a `-PorigamiDebugApp=true` (arm64) build.
    providers.gradleProperty("origamiTestNatives").orNull?.let { root ->
        sourceSets["androidTest"].jniLibs.srcDir(root)
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    // Runtime 1.8 can lose a state change applied while the Recomposer records another (b/419527812).
    implementation(platform("androidx.compose:compose-bom:2025.09.00"))
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("net.java.dev.jna:jna:5.19.1@aar")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test:rules:1.6.1")
    androidTestImplementation(platform("androidx.compose:compose-bom:2025.09.00"))
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}

dependencyLocking {
    lockAllConfigurations()
}
