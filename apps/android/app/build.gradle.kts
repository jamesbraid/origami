plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.plugin.compose")
}

fun gitMetadata(vararg arguments: String): Provider<String> {
    val command = providers.exec {
        workingDir(rootProject.projectDir)
        commandLine("git", "--no-optional-locks", *arguments)
        isIgnoreExitValue = true
    }
    return command.result.filter { it.exitValue == 0 }
        .flatMap { command.standardOutput.asText }
        .map(String::trim)
        .filter(String::isNotEmpty)
}

val selectedVersionName = providers.environmentVariable("ORIGAMI_VERSION")
    .map(String::trim)
    .filter(String::isNotEmpty)
    .orElse(gitMetadata("describe", "--tags", "--match", "v[0-9]*", "--always", "--dirty").map { it.removePrefix("v") })
    .orElse("unknown")

val gitVersionCode = gitMetadata("rev-parse", "--is-shallow-repository")
    .filter { it == "false" }
    .flatMap { gitMetadata("rev-list", "--count", "HEAD") }
    .map(String::toInt)

val selectedVersionCode = providers.gradleProperty("origamiVersionCode").map { value ->
    value.toIntOrNull()?.takeIf { it > 0 } ?: throw GradleException("origamiVersionCode must be a positive integer")
}.orElse(gitVersionCode).orElse(1)

val previewBuild = providers.gradleProperty("origamiPreview").map { value ->
    value.toBooleanStrictOrNull() ?: throw GradleException("origamiPreview must be true or false")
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
    buildTypes {
        debug { ndk { abiFilters += "x86_64" } }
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
    providers.gradleProperty("origamiArtifacts").orNull?.let { root ->
        sourceSets["main"].kotlin.directories += "$root/kotlin"
        sourceSets["main"].jniLibs.srcDir("$root/jniLibs")
        sourceSets["main"].assets.srcDir("$root/assets")
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.05.00"))
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.ui:ui")
    implementation("net.java.dev.jna:jna:5.19.1@aar")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.2.1")
    androidTestImplementation("androidx.test:runner:1.6.2")
    androidTestImplementation("androidx.test:rules:1.6.1")
    androidTestImplementation(platform("androidx.compose:compose-bom:2025.05.00"))
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
}

dependencyLocking {
    lockAllConfigurations()
}
