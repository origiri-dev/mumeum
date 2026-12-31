# Development tasks.
default:
    @just --list

#[ Documentation ]

# Generate and update all derived documentation across the workspace.
docs:
    tomet export .
    tomet format -i .

# Check that all documents parse, format cleanly, and match export targets.
docs-check:
    tomet check .
    tomet format --check .
    tomet export --check .
    @if [ -f .writ.tmt ] && command -v twrit >/dev/null 2>&1; then \
        twrit check .; \
    fi

#[ Development ]

# Fast check for pure logic crates without building Slint UI or full binary.
check-fast:
    cargo check -p mumeum-fs -p mumeum-selection -p mumeum-explorer -p mumeum-preview -p mumeum-properties

# Fast test for pure logic crates without compiling Slint UI.
test-fast:
    cargo test -p mumeum-fs -p mumeum-selection -p mumeum-explorer -p mumeum-preview -p mumeum-properties

#[ Build & Distribution ]

# Build the Linux release binary into `dist/linux/`.
dist-linux:
    cargo build --release -p mumeum
    mkdir -p dist/linux
    cp -f target/release/mumeum dist/linux/

# Run the mobile shell in desktop preview mode.
mobile-preview dir=".":
    cargo run -p mumeum-mobile -- {{dir}}

# Build an Android release APK for `abis` and copy it into `dist/android/`.
[private]
_mobile-apk abis out:
    cd apps/mobile && rm -rf android/app/src/main/jniLibs
    cd apps/mobile && cargo ndk {{abis}} -P 34 -o android/app/src/main/jniLibs build --release --lib -p mumeum-mobile
    cd apps/mobile/android && gradle assembleRelease
    mkdir -p dist/android
    cp -f apps/mobile/android/app/build/outputs/apk/release/app-release.apk dist/android/{{out}}
    cp -f apps/mobile/android/app/build/outputs/apk/release/app-release.apk dist/android/mumeum-mobile.apk

# Build Android release APK for arm64-v8a devices into `dist/android/`.
mobile-apk-arm: (_mobile-apk "-t arm64-v8a" "mumeum-mobile-arm64.apk")

# Build Android release APK for x86_64 emulators into `dist/android/`.
mobile-apk-x86: (_mobile-apk "-t x86_64" "mumeum-mobile-x86_64.apk")

# Build Android release APK matching the connected adb device ABI.
mobile-apk-auto:
    #!/usr/bin/env bash
    set -euo pipefail
    abi="$(adb shell getprop ro.product.cpu.abi | tr -d '\r')"
    case "$abi" in
        arm64-v8a) just mobile-apk-arm ;;
        x86_64)    just mobile-apk-x86 ;;
        *)
            echo "error: unsupported device ABI '$abi' (expected arm64-v8a or x86_64)" >&2
            exit 1
            ;;
    esac

# Install and launch the mobile APK on the connected Android device/emulator.
mobile-run: mobile-apk-auto
    adb install -r dist/android/mumeum-mobile.apk
    adb shell am start -n com.mumeum.mobile/android.app.NativeActivity
