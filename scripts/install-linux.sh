#!/bin/sh
set -eu
umask 077

fail() { echo "kodrik: $*" >&2; exit 1; }
version=latest
service=false
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || fail '--version requires a stable version'
            version=${2#v}; shift;;
        --service) service=true;;
        --help)
            echo 'Usage: sh install-linux.sh [--version VERSION] [--service]'
            exit 0;;
        *) fail "Unknown argument: $1";;
    esac
    shift
done
stable_version() {
    case "$1" in ''|*[!0-9.]*) return 1;; esac
    printf '%s\n' "$1" | LC_ALL=C grep -Eq '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
}
[ "$version" = latest ] || stable_version "$version" || fail 'Expected a stable version such as 1.2.3'
[ "$(uname -s)" = Linux ] || fail 'This installer requires Linux'
case "$(uname -m)" in
    x86_64|amd64) target=x86_64-unknown-linux-gnu;;
    aarch64|arm64) target=aarch64-unknown-linux-gnu;;
    *) fail 'Only Linux x86_64 and ARM64 are supported';;
esac
for tool in curl tar sha256sum awk grep mktemp; do
    command -v "$tool" >/dev/null 2>&1 || fail "Required command not found: $tool"
done
case "$HOME" in /*) ;; *) fail 'HOME must be an absolute path';; esac
binary="$HOME/.local/bin/kodrik"
if [ -d "$binary" ] || [ -L "$binary" ]; then
    fail 'Refusing to replace a directory or symlink at the executable path'
fi
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
unit="$unit_dir/kodrik-gateway.service"
if [ "$service" = true ]; then
    for tool in systemctl systemd-analyze; do
        command -v "$tool" >/dev/null 2>&1 || fail "Required command not found: $tool"
    done
    if [ ! -f "$HOME/.kodrik/config.toml" ] || [ ! -x "$binary" ]; then
        fail 'Install without --service first, then run kodrik to configure it before adding the service'
    fi
    systemctl --user show-environment >/dev/null || fail 'A working systemd user manager is required'
fi
mkdir -p "$(dirname "$binary")"
staging=$(mktemp -d "$(dirname "$binary")/.kodrik-install.XXXXXX")
trap 'rm -rf "$staging"' EXIT
trap 'exit 1' HUP INT TERM

if [ "$service" = true ]; then
    cat > "$staging/kodrik-gateway.service" <<'EOF'
# Managed by the Kodrik Linux installer.
[Unit]
Description=Kodrik gateway

[Service]
Type=simple
ExecStart=:%h/.local/bin/kodrik gateway
WorkingDirectory=%h/.kodrik/workspace
Restart=always
RestartSec=5
UMask=0077

[Install]
WantedBy=default.target
EOF
    if [ -e "$unit" ] || [ -L "$unit" ]; then
        if [ -L "$unit" ] || ! cmp -s "$unit" "$staging/kodrik-gateway.service"; then
            fail "Keeping existing customized service: $unit"
        fi
    fi
    systemd-analyze --user verify "$staging/kodrik-gateway.service"
fi

download() {
    curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
        --connect-timeout 15 --max-time 300 "$@"
}
base=https://github.com/suinly/kodrik/releases
if [ "$version" = latest ]; then
    resolved=$(download --output /dev/null --write-out '%{url_effective}' "$base/latest")
    case "$resolved" in
        "$base/tag/v"*) version=${resolved#"$base/tag/v"};;
        *) fail 'Cannot resolve the latest published stable release';;
    esac
    stable_version "$version" || fail 'Latest release does not have a stable version tag'
fi
name="kodrik-$version-$target.tar.gz"
download --output "$staging/$name" "$base/download/v$version/$name"
download --output "$staging/SHA256SUMS" "$base/download/v$version/SHA256SUMS"
awk -v name="$name" '
    $2 == name {
        count++
        if (NF != 2 || length($1) != 64 || $1 ~ /[^0-9a-fA-F]/) invalid=1
        print $1 "  " name
    }
    END { if (count != 1 || invalid) exit 1 }
' "$staging/SHA256SUMS" > "$staging/expected" || fail 'Missing, duplicate or invalid archive checksum'
(cd "$staging" && sha256sum --check expected) || fail 'Archive checksum mismatch; installation unchanged'

# Stream only the regular executable to a new file; archive paths never get extracted.
tar -tzf "$staging/$name" > "$staging/members"
awk '$0 == "kodrik" { count++ } END { exit count != 1 }' "$staging/members" || fail 'Missing or duplicate executable'
tar -tvzf "$staging/$name" -- kodrik > "$staging/entry"
awk 'substr($0, 1, 1) != "-" { invalid=1 } END { exit NR != 1 || invalid }' "$staging/entry" ||
    fail 'Executable must be a regular file'
tar -xOzf "$staging/$name" -- kodrik > "$staging/kodrik"
chmod 755 "$staging/kodrik"
reported=$("$staging/kodrik" --version) || fail 'Executable cannot run; Linux with glibc 2.39+ is required'
[ "$reported" = "kodrik $version" ] || fail 'Executable version mismatch; installation unchanged'
mv -f "$staging/kodrik" "$binary"
echo "Installed kodrik $version at $binary"
if [ "$service" = true ]; then
    mkdir -p "$unit_dir" "$HOME/.kodrik/workspace"
    chmod 700 "$HOME/.kodrik" "$HOME/.kodrik/workspace"
    if [ ! -e "$unit" ]; then
        # Link without replacement so a concurrently created unit is preserved.
        temporary_unit=$(mktemp "$unit_dir/.kodrik-gateway.XXXXXX")
        if ! cp "$staging/kodrik-gateway.service" "$temporary_unit" || ! ln "$temporary_unit" "$unit"; then
            rm -f "$temporary_unit"
            fail 'Cannot install service; binary installed, existing service preserved'
        fi
        rm -f "$temporary_unit"
    fi
    systemctl --user daemon-reload
    systemctl --user enable kodrik-gateway.service
    echo 'Service enabled. Start: systemctl --user start kodrik-gateway.service'
    echo 'Status: systemctl --user status kodrik-gateway.service'
    echo 'Logs: journalctl --user -u kodrik-gateway.service -f'
    echo 'Restart after updating: systemctl --user restart kodrik-gateway.service'
    echo 'Stop: systemctl --user stop kodrik-gateway.service'
fi
echo 'Add ~/.local/bin to PATH if needed, then run kodrik to configure and open the TUI.'
echo 'Running gateways were not restarted. Configuration and history were preserved.'
