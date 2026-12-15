#!/bin/bash
# Builds target/OpenSkyDrive.app and signs it.
#
# macOS grants Accessibility, Screen Recording and Microphone access to an app, identified by
# its signature. Running the bare binary would attach those grants to whichever terminal
# launched it, and an unsigned build would lose them on every rebuild.
#
# Usage: scripts/bundle.sh [debug|release]
# Signing identity: $OSD_SIGN_IDENTITY, else the first code-signing identity in the keychain,
# else an ad hoc signature (grants then reset on every rebuild).
set -euo pipefail

profile="${1:-debug}"
root="$(cd "$(dirname "$0")/.." && pwd)"
app="$root/target/OpenSkyDrive.app"

if [ "$profile" = release ]; then
    cargo build --manifest-path "$root/Cargo.toml" --release -p openskydrive
else
    cargo build --manifest-path "$root/Cargo.toml" -p openskydrive
fi

mkdir -p "$app/Contents/MacOS"
cp "$root/packaging/Info.plist" "$app/Contents/Info.plist"
cp "$root/target/$profile/openskydrive" "$app/Contents/MacOS/openskydrive"

identity="${OSD_SIGN_IDENTITY:-$(security find-identity -v -p codesigning | awk 'NR==1 && $2 ~ /^[0-9A-F]{40}$/ {print $2}')}"
if [ -z "$identity" ]; then
    echo "No signing identity found; using an ad hoc signature." >&2
    identity="-"
fi
codesign --force --options runtime --entitlements "$root/packaging/entitlements.plist" \
    --sign "$identity" "$app"
echo "$app"
