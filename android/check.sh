#!/usr/bin/env bash
# Checks the Android code after android/build.sh: format and lints, then the bridge between Java
# and Rust, run on the Java of this computer, 21 or later.
set -euo pipefail

readonly FORMATTER_VERSION=2.0.0
readonly FORMATTER_SHA256=c78feb48c549fa7114b7ea11db3b456808f7b371ffe84e6643a44dd2f9588639
readonly TARGET=aarch64-linux-android
readonly NDK_VERSION=29.0.14206865
readonly MIN_SDK=30

cd "$(dirname "$0")/.."
readonly OUT="$PWD/target/android"
readonly CLASSPATH="$OUT/test-classes:$OUT/classes:$ANDROID_HOME/platforms/android-36/android.jar"
readonly NDK_BIN="$ANDROID_HOME/ndk/$NDK_VERSION/toolchains/llvm/prebuilt/linux-x86_64/bin"

formatter="$OUT/google-java-format.jar"
curl --fail --silent --show-error --location --output "$formatter" \
  "https://github.com/google/google-java-format/releases/download/v$FORMATTER_VERSION/google-java-format-$FORMATTER_VERSION-all-deps.jar"
echo "$FORMATTER_SHA256  $formatter" | sha256sum --check --quiet
find android/app/java android/test -name '*.java' -print0 |
  xargs -0 java -jar "$formatter" --dry-run --set-exit-if-changed

CC_aarch64_linux_android="$NDK_BIN/$TARGET$MIN_SDK-clang" \
  AR_aarch64_linux_android="$NDK_BIN/llvm-ar" \
  cargo clippy --locked --package fortress-android --target "$TARGET" -- -D warnings

cargo build --locked --package fortress-android
mkdir -p "$OUT/test-classes"
find android/test -name '*.java' -print0 |
  xargs -0 javac --release 17 -encoding UTF-8 -Xlint:all -Werror -classpath "$CLASSPATH" \
    -d "$OUT/test-classes"
timeout 120 java -Djava.library.path=target/debug -classpath "$CLASSPATH" \
  io.github.neotoxicoff.fortress.BridgeTest
