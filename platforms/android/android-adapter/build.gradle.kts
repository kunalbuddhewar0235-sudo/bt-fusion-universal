import org.gradle.api.GradleException
import org.gradle.api.tasks.Exec

plugins {
    id("com.android.library")
}

val repositoryRoot = rootProject.projectDir.resolve("../..").canonicalFile
val rustJniLibsDirectory = layout.buildDirectory.dir("generated/rustJniLibs")
val sdkRootPath = System.getenv("ANDROID_SDK_ROOT") ?: System.getenv("ANDROID_HOME")
val explicitNdkPath = System.getenv("ANDROID_NDK_HOME") ?: System.getenv("ANDROID_NDK_ROOT")
val ndkRoot = explicitNdkPath?.let(::File)
    ?: sdkRootPath?.let { sdk -> File(sdk, "ndk").listFiles()
        ?.filter { it.isDirectory && File(it, "source.properties").isFile }
        ?.maxByOrNull { it.name } }
    ?: throw GradleException("Android NDK is required to build the Rust JNI library. Install NDK 27.2.12479018.")

val hostTag = when {
    System.getProperty("os.name").startsWith("Mac", ignoreCase = true) -> "darwin-x86_64"
    System.getProperty("os.name").startsWith("Windows", ignoreCase = true) -> "windows-x86_64"
    else -> "linux-x86_64"
}
val rustAndroidLinker = File(
    ndkRoot,
    "toolchains/llvm/prebuilt/$hostTag/bin/aarch64-linux-android26-clang",
)
if (!rustAndroidLinker.isFile) {
    throw GradleException("Android Rust linker not found: $rustAndroidLinker")
}

android {
    namespace = "dev.btfusion.android"
    compileSdk = 36

    defaultConfig {
        minSdk = 26
        consumerProguardFiles("consumer-rules.pro")
        ndk {
            abiFilters += "arm64-v8a"
        }
    }

    sourceSets.getByName("main").jniLibs.srcDir(rustJniLibsDirectory)

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    testOptions { unitTests.isReturnDefaultValues = true }
}

val installAndroidRustTarget by tasks.registering(Exec::class) {
    workingDir(repositoryRoot)
    commandLine("rustup", "target", "add", "aarch64-linux-android")
}

val buildRustAndroidJni by tasks.registering(Exec::class) {
    dependsOn(installAndroidRustTarget)
    workingDir(repositoryRoot)
    environment("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER", rustAndroidLinker.absolutePath)
    environment("ANDROID_NDK_HOME", ndkRoot.absolutePath)
    commandLine(
        "cargo", "build",
        "--manifest-path", repositoryRoot.resolve("Cargo.toml").absolutePath,
        "--release",
        "--target", "aarch64-linux-android",
    )
    inputs.files(fileTree(repositoryRoot) {
        include("Cargo.toml", "Cargo.lock", "src/**")
    })
    outputs.file(rustJniLibsDirectory.map { it.file("arm64-v8a/libbt_fusion_core.so") })
    doLast {
        val compiledLibrary = repositoryRoot.resolve("target/aarch64-linux-android/release/libbt_fusion_core.so")
        if (!compiledLibrary.isFile) {
            throw GradleException("Rust Android build completed without producing $compiledLibrary")
        }
        val destination = rustJniLibsDirectory.get().dir("arm64-v8a").file("libbt_fusion_core.so").asFile
        destination.parentFile.mkdirs()
        compiledLibrary.copyTo(destination, overwrite = true)
    }
}

tasks.named("preBuild").configure {
    dependsOn(buildRustAndroidJni)
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
