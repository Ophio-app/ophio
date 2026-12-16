import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val ophioAndroidChannel = providers.gradleProperty("ophioAndroidChannel").orElse("direct").get()
require(ophioAndroidChannel == "direct" || ophioAndroidChannel == "play") {
    "ophioAndroidChannel must be direct or play."
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

val personalSigning = when (val setting = providers.environmentVariable("OPHIO_PERSONAL_SIGNING").orElse("0").get()) {
    "0" -> false
    "1" -> true
    else -> error("OPHIO_PERSONAL_SIGNING must be 0 or 1, not '$setting'")
}

android {
    compileSdk = 37
    namespace = "app.ophio"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "app.ophio"
        // Keep the Kotlin namespace but give the development key its own installed app.
        if (personalSigning) {
            applicationIdSuffix = ".dev"
            resValue("string", "dev_app_name", "Øphio Dev")
        }
        manifestPlaceholders["appLabel"] = if (personalSigning) "@string/dev_app_name" else "@string/app_name"
        manifestPlaceholders["mainActivityLabel"] = if (personalSigning) "@string/dev_app_name" else "@string/main_activity_title"
        minSdk = 29
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "false"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    // A build-type manifest is higher priority than the main and library
    // manifests. Both profiles use the same Play overlay without new flavors.
    if (ophioAndroidChannel == "play") {
        sourceSets.named("debug") { manifest.srcFile("src/play/AndroidManifest.xml") }
        sourceSets.named("release") { manifest.srcFile("src/play/AndroidManifest.xml") }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
        if (personalSigning) resValues = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
    androidChannel = ophioAndroidChannel
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
}

apply(from = file("tauri.build.gradle.kts"))
