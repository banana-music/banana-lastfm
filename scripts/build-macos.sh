#!/bin/bash
# Builds the program that a release has for macOS. It is only for Macs with Apple silicon, from macOS 15 on.
#   bash scripts/build-macos.sh [file]
# Writes dist/bin/banana-lastfm-macos unless another file is given. Nothing is uploaded.
# A build that can connect also needs BANANA_LASTFM_API_KEY and BANANA_LASTFM_SECRET set; never write them into a file here.
# Needs a Mac with Apple silicon and Apple's command line tools.
set -euo pipefail
cd "$(dirname "$0")/.."
out=${1:-dist/bin/banana-lastfm-macos}
# A bare name would be looked up in PATH when it is started below.
[[ $out == */* ]] || out=./$out

fail() {
  echo "build-macos: $1" >&2
  exit 1
}

# The oldest macOS that Banana runs on.
export MACOSX_DEPLOYMENT_TARGET=15.0
# For a recent macOS, the tool Rust 1.97.1 strips with writes the symbol names misaligned (llvm/llvm-project#203680), and macOS 27
# then refuses to load the parts that run inside the compiler. So Rust strips nothing, and Apple's tool strips the program below.
export CARGO_PROFILE_RELEASE_STRIP=none
# Cargo can take this folder from other settings too. Naming it here makes sure that the program below is from this build.
built=${CARGO_TARGET_DIR:-target}
cargo build --release --locked --target-dir "$built" --target aarch64-apple-darwin
mkdir -p "$(dirname "$out")"
xcrun strip -x -o "$out" "$built/aarch64-apple-darwin/release/banana-lastfm"
# Strip signs the program under the name of the file. This signs it under its own name, also without a certificate.
codesign --force --sign - --identifier banana-lastfm "$out"
codesign --verify --strict "$out"

# LLVM's lipo puts a space after the name, and xargs takes it off.
archs=$(lipo -archs "$out" | xargs)
[ "$archs" = arm64 ] || fail "the program must be arm64 and nothing else, not: $archs"

libraries=$(otool -L "$out" | awk '/^\t/ { print $1 }')
[ -n "$libraries" ] || fail 'no library names found in the program'
foreign=$(grep -Ev '^(/usr/lib|/System/Library)/' <<<"$libraries" || true)
[ -z "$foreign" ] || fail "the program needs a library that is not part of macOS: $foreign"

oldest=$(otool -l "$out" | awk '$1 == "minos" { print $2 }')
[ "$oldest" = 15.0 ] || fail "the program must be for macOS 15.0 and later, not for: $oldest"

# Where the symbol names start has to be a multiple of 8, see above. macOS still opens a program where it isn't.
[ "$(otool -l "$out" | awk '$1 == "stroff" { print $2 % 8 }')" = 0 ] || fail 'the symbol names are misaligned'

# Without a folder for its data the add-on says so and ends, before it asks Last.fm for anything.
said=$(env -u BANANA_ADDON_DATA "$out" </dev/null 2>&1 || true)
[ "$said" = 'banana-lastfm: BANANA_ADDON_DATA is not set' ] || fail "the program does not start: $said"
echo "build-macos: wrote $out ($archs, macOS 15.0 and later)"
