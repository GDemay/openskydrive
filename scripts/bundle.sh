#!/bin/bash
# Builds target/OpenSkyDrive.app and signs it.
#
# macOS grants Accessibility, Screen Recording and Microphone access to an app, identified by
# its signature. Running the bare binary would attach those grants to whichever terminal
# launched it, and an unsigned build would lose them on every rebuild.
#
# Usage: scripts/bundle.sh [debug|release]
# Signing identity: $OSD_SIGN_IDENTITY, else the first code-signing identity in the keychain,
# else an ad hoc signature (grants then reset on every rebuild). `-` asks for ad hoc.
# $OSD_BINARY: a binary that is already built (a universal one, for a release) to bundle
# instead of building one here.
set -euo pipefail

profile="${1:-debug}"
case "$profile" in
    debug|release) ;;
    *)
        echo "Usage: scripts/bundle.sh [debug|release]" >&2
        exit 1
        ;;
esac
root="$(cd "$(dirname "$0")/.." && pwd)"
target_dir="${CARGO_TARGET_DIR:-$root/target}"
app="$root/target/OpenSkyDrive.app"

binary="${OSD_BINARY:-}"
if [ -z "$binary" ]; then
    if [ "$profile" = release ]; then
        cargo build --manifest-path "$root/Cargo.toml" --release --locked -p openskydrive
    else
        cargo build --manifest-path "$root/Cargo.toml" -p openskydrive
    fi
    binary="${target_dir%/}/$profile/openskydrive"
fi

# Start clean, so nothing from an earlier build stays inside the signed bundle.
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$root/packaging/Info.plist" "$app/Contents/Info.plist"
cp "$root/packaging/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
cp "$binary" "$app/Contents/MacOS/openskydrive"
# The teaching board's page and the libraries it uses, all loaded from the bundle, never the
# network.
cp -R "$root/crates/osd-board/web" "$app/Contents/Resources/board"

# The app's version is the workspace's.
version="$(awk -F'"' '/^\[workspace.package\]/ {found = 1} found && /^version/ {print $2; exit}' "$root/Cargo.toml")"
[ -n "$version" ] || { echo "No version found in Cargo.toml." >&2; exit 1; }
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$app/Contents/Info.plist"

identity="${OSD_SIGN_IDENTITY:-$(security find-identity -v -p codesigning | awk 'NR==1 && $2 ~ /^[0-9A-F]{40}$/ {print $2}')}"
if [ -z "$identity" ]; then
    echo "No signing identity found; using an ad hoc signature." >&2
    identity="-"
fi
# Notarisation needs a secure timestamp, which asks Apple's server. Only a named identity
# given for a release gets one, so everyday builds stay offline and fast; an ad hoc
# signature cannot have one at all.
timestamp="--timestamp=none"
if [ -n "${OSD_SIGN_IDENTITY:-}" ] && [ "$identity" != "-" ]; then
    timestamp="--timestamp"
fi
codesign --force --options runtime --entitlements "$root/packaging/entitlements.plist" \
    "$timestamp" --sign "$identity" "$app"
echo "$app"
