#!/usr/bin/env bash
# Builds target/android/fortress-unsigned.apk for 64-bit phones, with the tools of the Android SDK
# alone: no Gradle. Needs ANDROID_HOME, a JDK, zip, the Rust target aarch64-linux-android, and the
# page compiled by `npm run build`.
#
#   android/build.sh [application id]
#
# Another application id makes an app that installs beside the real one, to try a build.
set -euo pipefail

readonly BUILD_TOOLS_VERSION=36.0.0
readonly NDK_VERSION=29.0.14206865
readonly PLATFORM=android-36
readonly MIN_SDK=30
readonly TARGET=aarch64-linux-android
# Phones with 16 KB memory pages load only libraries aligned on them.
readonly PAGE_BYTES=16384

cd "$(dirname "$0")/.."
readonly APP_ID="${1:-io.github.neotoxicoff.fortress}"
readonly OUT="$PWD/target/android"
readonly TOOLS="$ANDROID_HOME/build-tools/$BUILD_TOOLS_VERSION"
readonly ANDROID_JAR="$ANDROID_HOME/platforms/$PLATFORM/android.jar"
readonly NDK_BIN="$ANDROID_HOME/ndk/$NDK_VERSION/toolchains/llvm/prebuilt/linux-x86_64/bin"

"$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager" --install \
  "build-tools;$BUILD_TOOLS_VERSION" "ndk;$NDK_VERSION" "platforms;$PLATFORM" > /dev/null

rm -rf "$OUT"
mkdir -p "$OUT/classes" "$OUT/gen" "$OUT/apk/lib/arm64-v8a"

version="$(grep -m1 '^version = ' Cargo.toml | cut -d '"' -f 2)"
IFS=. read -r major minor build <<< "$version"
version_code=$((major * 10000 + minor * 100 + build))

echo "Rust library, version $version ($version_code)"
CC_aarch64_linux_android="$NDK_BIN/$TARGET$MIN_SDK-clang" \
  AR_aarch64_linux_android="$NDK_BIN/llvm-ar" \
  CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$NDK_BIN/$TARGET$MIN_SDK-clang" \
  CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=$PAGE_BYTES" \
  cargo build --locked --release --package fortress-android --target "$TARGET"
cp "target/$TARGET/release/libfortress_android.so" "$OUT/apk/lib/arm64-v8a/"

echo "Resources and manifest"
"$TOOLS/aapt2" compile --dir android/app/res -o "$OUT/res.zip"
"$TOOLS/aapt2" link -o "$OUT/fortress.zip" -I "$ANDROID_JAR" \
  --manifest android/app/AndroidManifest.xml --java "$OUT/gen" \
  --rename-manifest-package "$APP_ID" \
  --version-code "$version_code" --version-name "$version" "$OUT/res.zip"

echo "Java"
# Deprecation stays quiet: Android 11 and 12 only have the calls that later versions replaced.
find android/app/java "$OUT/gen" -name '*.java' -print0 |
  xargs -0 javac --release 17 -encoding UTF-8 -Xlint:all,-deprecation,-options -Werror \
    -classpath "$ANDROID_JAR" -d "$OUT/classes"
find "$OUT/classes" -name '*.class' -print0 |
  xargs -0 "$TOOLS/d8" --release --min-api "$MIN_SDK" --lib "$ANDROID_JAR" --output "$OUT/apk"

echo "Package"
# Stored, not compressed: Android then runs the library from the package itself.
(cd "$OUT/apk" && zip -q -0 -r "$OUT/fortress.zip" classes.dex lib)
"$TOOLS/zipalign" -P $((PAGE_BYTES / 1024)) 4 "$OUT/fortress.zip" "$OUT/fortress-unsigned.apk"
"$TOOLS/zipalign" -c -P $((PAGE_BYTES / 1024)) 4 "$OUT/fortress-unsigned.apk"
echo "$OUT/fortress-unsigned.apk"
