#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
package=macos/KodrikLive
profile=${KODRIK_BUILD_PROFILE:-release}
case "$profile" in
    debug) cargo build --locked -p kodrik --bin kodrik ;;
    release) cargo build --locked --release -p kodrik --bin kodrik ;;
    *) exit 2 ;;
esac
swift build --package-path "$package" -c release
bin=$(swift build --package-path "$package" -c release --show-bin-path)
app="target/$profile/Kodrik Live.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Frameworks" "$contents/Resources"
cp "$package/Info.plist" "$contents/"
cp target/$profile/kodrik "$bin/KodrikLive" "$contents/MacOS/"
ditto "$bin/WebRTC.framework" "$contents/Frameworks/WebRTC.framework"
cp "$package"/.build/artifacts/*/WebRTC/WebRTC.xcframework/LICENSE "$contents/Resources/WebRTC-LICENSE"
install_name_tool -add_rpath '@executable_path/../Frameworks' "$contents/MacOS/KodrikLive"
identity=${KODRIK_SIGN_IDENTITY:-}
if [ -z "$identity" ]; then
    identities=$(security find-identity -p codesigning)
    case "$identities" in
        *'"Kodrik Local"'*) identity="Kodrik Local" ;;
        *'"Codrik Local"'*) identity="Codrik Local" ;;
        *) identity=-; echo "No local signing identity. Using ad-hoc signing." >&2 ;;
    esac
fi
for item in "$contents/Frameworks/WebRTC.framework" "$contents/MacOS/kodrik" "$app"; do
    codesign --force --timestamp=none --sign "$identity" "$item"
done
codesign --verify --deep --strict "$app"
printf 'Built %s/%s\n' "$PWD" "$app"
