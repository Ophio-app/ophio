// SPDX-License-Identifier: Apache-2.0
import javax.inject.Inject
import org.gradle.api.file.FileSystemOperations
import org.jetbrains.kotlin.gradle.dsl.JvmTarget
plugins {
    id("com.android.library")
    id("org.jetbrains.kotlin.android")
}

val ophioAndroidChannel = providers.gradleProperty("ophioAndroidChannel").orElse("direct").get()
require(ophioAndroidChannel == "direct" || ophioAndroidChannel == "play") {
    "ophioAndroidChannel must be direct or play."
}

android {
    namespace = "app.ophio.device"
    compileSdk = 37
    defaultConfig {
        minSdk = 29
        testInstrumentationRunner = "app.ophio.device.KeyChecks"
        consumerProguardFiles("consumer-rules.pro")
        buildConfigField("boolean", "PLAY_CHANNEL", (ophioAndroidChannel == "play").toString())
    }
    buildFeatures { buildConfig = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
}

// Package only the app's real network policy, and only in the instrumentation APK.
abstract class PreviewNetworkPolicy @Inject constructor(private val files: FileSystemOperations) : DefaultTask() {
    @get:InputFile
    @get:PathSensitive(PathSensitivity.RELATIVE)
    abstract val policy: RegularFileProperty

    @get:OutputDirectory
    abstract val resources: DirectoryProperty

    @TaskAction
    fun copyPolicy() {
        files.sync {
            from(policy)
            into(resources.dir("xml"))
        }
    }
}

androidComponents {
    onVariants { variant ->
        val testResources = variant.androidTest?.sources?.res ?: return@onVariants
        val copyPolicy = tasks.register<PreviewNetworkPolicy>("${variant.name}PreviewTestNetworkPolicy") {
            policy.set(layout.projectDirectory.file("../../../gen/android/app/src/main/res/xml/network_security_config.xml"))
            resources.set(layout.buildDirectory.dir("generated/previewTestPolicy/${variant.name}"))
        }
        testResources.addGeneratedSourceDirectory(copyPolicy, PreviewNetworkPolicy::resources)
    }
}

kotlin { compilerOptions { jvmTarget = JvmTarget.JVM_1_8 } }
dependencies {
    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("androidx.window:window:1.4.0")
    implementation("androidx.window:window-java:1.4.0")
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("com.google.zxing:core:3.5.3")
    implementation("org.unifiedpush.android:connector:3.3.6")
    implementation(project(":tauri-android"))
    testImplementation("junit:junit:4.13.2")
    // Android ships org.json; JVM tests need its real implementation, not the SDK stub.
    testImplementation("org.json:json:20250517")
    // PreviewChecks builds the Invoke that tauri-android's Jackson types.
    androidTestImplementation("com.fasterxml.jackson.core:jackson-databind:2.15.3")
}
