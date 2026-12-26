#!/bin/sh
# The core for the TV box (32 bits) and for the emulator, as the programs `libcine.so` an app may start:
#   ANDROID_NDK=D:/Android/Sdk/ndk/<version> sh android.sh [folder of the app's jniLibs]
set -e
cd "$(dirname "$0")"
: "${ANDROID_NDK:?where the NDK lies}"
bin=$(echo "$ANDROID_NDK"/toolchains/llvm/prebuilt/*/bin)
case $(uname) in MINGW* | MSYS*) cmd=.cmd exe=.exe ;; esac
for t in armv7-linux-androideabi:armv7a-linux-androideabi28 i686-linux-android:i686-linux-android28; do
    low=$(echo "${t%%:*}" | tr - _)
    cc="$bin/${t##*:}-clang$cmd"
    export "CC_$low=$cc" "CXX_$low=$bin/${t##*:}-clang++$cmd" "AR_$low=$bin/llvm-ar$exe"
    export "CARGO_TARGET_$(echo "$low" | tr a-z A-Z)_LINKER=$cc"
done
export ANDROID_NDK_ROOT="$ANDROID_NDK"
# the workspace links the C library in, for Windows; on Android a program without the one of the system finds no names
export RUSTFLAGS="-C target-feature=-crt-static"
# only here: from 1.1.3 on it brings parking_lot 0.13, whose futex_time64 makes Android 9 kill a program of 32 bits;
# Windows keeps the newer one, which mends a race
cp Cargo.lock target/Cargo.lock.kept
trap 'cp target/Cargo.lock.kept Cargo.lock' EXIT
cargo update -p leaky-bucket --precise 1.1.2
cargo build --release --target armv7-linux-androideabi --target i686-linux-android
[ -z "$1" ] && exit
for t in armv7-linux-androideabi:armeabi-v7a i686-linux-android:x86; do
    mkdir -p "$1/${t##*:}"
    cp "target/${t%%:*}/release/cine" "$1/${t##*:}/libcine.so"
done
