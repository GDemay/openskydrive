#!/bin/bash
# Installs the latest OpenSkyDrive release into /Applications and opens it.
#
#   curl -fsSL https://raw.githubusercontent.com/OpenSkyDrive/openskydrive/main/scripts/install.sh | bash
#
# It downloads the app and its checksum from the GitHub release, checks one against the
# other, and replaces an earlier copy. Nothing is installed outside the app itself.
# $OSD_INSTALL_DIR: where to put the app (default /Applications, or ~/Applications when
# that cannot be written). $OSD_RELEASE_URL: another place to download from, for testing.
# $OSD_NO_OPEN: set it to install without opening the app.
set -euo pipefail

base="${OSD_RELEASE_URL:-https://github.com/OpenSkyDrive/openskydrive/releases/latest/download}"

fail() {
    echo "install: $1" >&2
    exit 1
}

[ "$(uname -s)" = Darwin ] || fail "OpenSkyDrive only runs on macOS."
major="$(sw_vers -productVersion | cut -d. -f1)"
[ "$major" -ge 14 ] || fail "macOS 14 or later is needed; this Mac has $(sw_vers -productVersion)."

destination="${OSD_INSTALL_DIR:-/Applications}"
if [ -z "${OSD_INSTALL_DIR:-}" ] && [ ! -w "$destination" ]; then
    destination="$HOME/Applications"
fi
mkdir -p "$destination"

work="$(mktemp -d)"
stage=""
cleanup() {
    rm -rf "$work"
    [ -z "$stage" ] || rm -rf "$stage"
}
trap cleanup EXIT

echo "Downloading OpenSkyDrive…"
curl -fsSL --proto '=https,file' -o "$work/OpenSkyDrive.zip" "$base/OpenSkyDrive.zip" \
    || fail "the download failed."
curl -fsSL --proto '=https,file' -o "$work/OpenSkyDrive.zip.sha256" "$base/OpenSkyDrive.zip.sha256" \
    || fail "the checksum could not be downloaded."

expected="$(awk '{print $1; exit}' "$work/OpenSkyDrive.zip.sha256")"
actual="$(shasum -a 256 "$work/OpenSkyDrive.zip" | awk '{print $1}')"
[ -n "$expected" ] && [ "$expected" = "$actual" ] || fail "the download does not match its checksum."

ditto -x -k "$work/OpenSkyDrive.zip" "$work/unpacked"
[ -d "$work/unpacked/OpenSkyDrive.app" ] || fail "the download does not hold the app."
codesign --verify --strict "$work/unpacked/OpenSkyDrive.app" || fail "the app's signature is broken."

if pgrep -xq openskydrive; then
    echo "OpenSkyDrive is running; quit it from the menu bar, then run this again." >&2
    exit 1
fi
is_update=false
if [ -d "$destination/OpenSkyDrive.app" ]; then
    is_update=true
fi
# Stage on the same filesystem so the existing copy is replaced only after the new one is
# copied in full, and can be restored if the final move fails.
stage="$(mktemp -d "$destination/.OpenSkyDrive.install.XXXXXX")"
ditto "$work/unpacked/OpenSkyDrive.app" "$stage/OpenSkyDrive.app"
if [ "$is_update" = true ]; then
    mv "$destination/OpenSkyDrive.app" "$stage/previous.app"
fi
if ! mv "$stage/OpenSkyDrive.app" "$destination/OpenSkyDrive.app"; then
    if [ "$is_update" = true ] && [ -d "$stage/previous.app" ]; then
        mv "$stage/previous.app" "$destination/OpenSkyDrive.app" || true
    fi
    fail "could not replace $destination/OpenSkyDrive.app."
fi

# An ad hoc signature is different in every build, so permissions given to the earlier copy
# no longer apply to this one, yet System Settings still shows them switched on. Clearing
# them lets the app ask again cleanly. A Developer ID build keeps its permissions.
# The output is read whole first: `grep -q` stops at the match, and under `pipefail` the
# signal codesign then gets would make the test fail although the signature is ad hoc.
signature="$(codesign -dv "$destination/OpenSkyDrive.app" 2>&1 || true)"
if [ "$is_update" = true ] && printf '%s\n' "$signature" | grep -qx 'Signature=adhoc'; then
    tccutil reset All dev.openskydrive.app >/dev/null 2>&1 || true
    echo "This update needs its permissions given again; the app will ask."
fi

if [ -n "${OSD_NO_OPEN:-}" ]; then
    echo "Installed in $destination."
    exit 0
fi
echo "Installed in $destination. Opening it: it will ask for your OpenAI API key and for three permissions."
open "$destination/OpenSkyDrive.app"
