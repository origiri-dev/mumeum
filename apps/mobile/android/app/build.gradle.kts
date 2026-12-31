plugins {
    id("com.android.application")
}

android {
    namespace = "com.mumeum.mobile"
    compileSdk = 34

    defaultConfig {
        applicationId = "com.mumeum.mobile"
        minSdk = 26
        targetSdk = 34
        versionCode = 1
        versionName = "0.1.0"
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }

    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    signingConfigs {
        getByName("debug") {
            storeFile =
                file(
                    System.getenv("CARGO_APK_RELEASE_KEYSTORE")
                        ?: "${System.getProperty("user.home")}/.android/debug.keystore",
                )
            storePassword = System.getenv("CARGO_APK_RELEASE_KEYSTORE_PASSWORD") ?: "android"
            keyAlias = "androiddebugkey"
            keyPassword = System.getenv("CARGO_APK_RELEASE_KEYSTORE_PASSWORD") ?: "android"
        }
    }

    buildTypes {
        release {
            signingConfig = signingConfigs.getByName("debug")
            isMinifyEnabled = false
        }
    }
}
