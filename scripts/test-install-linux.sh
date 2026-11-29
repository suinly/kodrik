#!/bin/sh
set -eu
script=$(cd "$(dirname "$0")" && pwd)/install-linux.sh
test_dir=$(mktemp -d)
trap 'rm -rf "$test_dir"' EXIT HUP INT TERM
export TEST_ROOT="$test_dir" TEST_ARCH=x86_64 TEST_OS=Linux
export HOME="$test_dir/home with spaces %value \$dollar"
export XDG_CONFIG_HOME="$HOME/.config"
if [ -z "${XDG_RUNTIME_DIR:-}" ]; then
    export XDG_RUNTIME_DIR="$test_dir/runtime"
    mkdir -m 700 "$XDG_RUNTIME_DIR"
fi
mkdir -p "$test_dir/bin" "$test_dir/package" "$HOME/.kodrik"
printf 'preserve credentials\n' > "$HOME/.kodrik/config.toml"
printf 'preserve history\n' > "$HOME/.kodrik/history.db"
if [ "$#" -gt 0 ]; then
    cp "$1" "$test_dir/package/kodrik"
    version=$("$1" --version)
    version=${version#kodrik }
else
    version=1.2.3
    printf '#!/bin/sh\nprintf "kodrik 1.2.3\\n"\n' > "$test_dir/package/kodrik"
fi
chmod +x "$test_dir/package/kodrik"
export TEST_VERSION="$version"
cat > "$test_dir/bin/uname" <<'EOF'
#!/bin/sh
case "$1" in -s) echo "$TEST_OS";; -m) echo "$TEST_ARCH";; *) exit 1;; esac
EOF
cat > "$test_dir/bin/curl" <<'EOF'
#!/bin/sh
set -eu
output=
url=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --output) output=$2; shift;;
        --proto|--proto-redir|--write-out|--connect-timeout|--max-time) shift;;
        https://*) url=$1;;
    esac
    shift
done
printf '%s\n' "$url" >> "$TEST_ROOT/urls"
[ "${TEST_DOWNLOAD_FAIL:-0}" = 0 ] || exit 22
case "$url" in
    https://github.com/suinly/kodrik/releases/latest)
        printf 'https://github.com/suinly/kodrik/releases/tag/%s' "${TEST_TAG:-v$TEST_VERSION}";;
    https://github.com/suinly/kodrik/releases/download/v"$TEST_VERSION"/SHA256SUMS)
        cp "$TEST_ROOT/SHA256SUMS" "$output";;
    https://github.com/suinly/kodrik/releases/download/v"$TEST_VERSION"/kodrik-"$TEST_VERSION"-"${TEST_TARGET:-x86_64-unknown-linux-gnu}".tar.gz)
        cp "$TEST_ROOT/archive.tar.gz" "$output";;
    *) echo "Unexpected URL: $url" >&2; exit 1;;
esac
EOF
cat > "$test_dir/bin/systemctl" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$TEST_ROOT/service-calls"
[ "${TEST_SERVICE_FAIL:-0}" = 0 ]
EOF
cat > "$test_dir/bin/systemd-analyze" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >> "$TEST_ROOT/validate-calls"
[ "${TEST_VALIDATE_FAIL:-0}" = 0 ] || exit 1
if [ -n "${TEST_SYSTEMD_ANALYZE:-}" ]; then "$TEST_SYSTEMD_ANALYZE" "$@"; fi
EOF
chmod +x "$test_dir/bin/"*
export PATH="$test_dir/bin:$PATH"
archive_name="kodrik-$version-x86_64-unknown-linux-gnu.tar.gz"
package() {
    tar -czf "$test_dir/archive.tar.gz" -C "$test_dir/package" "$@"
    hash=$(sha256sum "$test_dir/archive.tar.gz")
    hash=${hash%% *}
    printf '%s  %s\n' "$hash" "$archive_name" > "$test_dir/SHA256SUMS"
}
install_package() { sh "$script" "$@"; }
unchanged() {
    cmp "$test_dir/previous" "$HOME/.local/bin/kodrik"
    test "$(cat "$HOME/.kodrik/config.toml")" = 'preserve credentials'
    test "$(cat "$HOME/.kodrik/history.db")" = 'preserve history'
    test -z "$(find "$HOME/.local/bin" -name '.kodrik-install.*' -print)"
}
reject() {
    if install_package "$@" > "$test_dir/failure" 2>&1; then
        echo "Unexpected success: $*" >&2; exit 1
    fi
    unchanged
}
package kodrik
env HOME="$test_dir/fresh home" XDG_CONFIG_HOME="$test_dir/fresh home/.config" sh "$script" --version "$version"
cmp "$test_dir/package/kodrik" "$test_dir/fresh home/.local/bin/kodrik"
test ! -e "$test_dir/fresh home/.kodrik/config.toml"
install_package
cmp "$test_dir/package/kodrik" "$HOME/.local/bin/kodrik"
cp "$HOME/.local/bin/kodrik" "$test_dir/previous"
test ! -e "$test_dir/service-calls"
printf 'old binary\n' > "$HOME/.local/bin/kodrik"
install_package --version "v$version"
unchanged
grep -q '/releases/latest$' "$test_dir/urls"
grep -q "/releases/download/v$version/$archive_name" "$test_dir/urls"

for arch in aarch64 arm64 amd64; do
    case "$arch" in
        amd64) target=x86_64-unknown-linux-gnu;;
        *) target=aarch64-unknown-linux-gnu;;
    esac
    archive_name="kodrik-$version-$target.tar.gz"
    package kodrik
    (TEST_ARCH=$arch TEST_TARGET=$target install_package --version "$version")
    unchanged
done
archive_name="kodrik-$version-x86_64-unknown-linux-gnu.tar.gz"
package kodrik
(TEST_OS=Darwin reject)
(TEST_ARCH=i686 reject)
(TEST_DOWNLOAD_FAIL=1 reject)
(TEST_TAG=v1.2.3-rc1 reject)
(TEST_TAG=https://invalid.example/v1.2.3 reject)
reject --unknown
reject --version
reject --version '../1.2.3'
reject --version '1.2.3-rc1'
reject --version '01.2.3'
reject --version "1.2.3
4.5.6"

printf '%064d  %s\n' 0 "$archive_name" > "$test_dir/SHA256SUMS"
reject
package kodrik
cat "$test_dir/SHA256SUMS" > "$test_dir/duplicate"
cat "$test_dir/duplicate" >> "$test_dir/SHA256SUMS"
reject
printf 'invalid  %s\n' "$archive_name" > "$test_dir/SHA256SUMS"
reject
printf '%064d  unrelated.tar.gz\n' 0 > "$test_dir/SHA256SUMS"
reject
printf 'not a tar archive\n' > "$test_dir/package/other"
package other
reject
package kodrik kodrik
reject
mv "$test_dir/package/kodrik" "$test_dir/package/original"
ln -s original "$test_dir/package/kodrik"
package kodrik original
reject
rm "$test_dir/package/kodrik"
ln "$test_dir/package/original" "$test_dir/package/kodrik"
package original kodrik
reject
rm "$test_dir/package/kodrik"
printf '#!/bin/sh\necho "kodrik 999.0.0"\n' > "$test_dir/package/kodrik"
chmod +x "$test_dir/package/kodrik"
package kodrik
reject
cp "$test_dir/package/original" "$test_dir/package/kodrik"
package kodrik

(TEST_SERVICE_FAIL=1 reject --service)
(TEST_VALIDATE_FAIL=1 reject --service)
mv "$HOME/.kodrik/config.toml" "$test_dir/config"
if install_package --service > "$test_dir/failure" 2>&1; then
    echo 'Service installation must require configuration' >&2; exit 1
fi
mv "$test_dir/config" "$HOME/.kodrik/config.toml"
unchanged
install_package --service
unit="$HOME/.config/systemd/user/kodrik-gateway.service"
test -f "$unit"
test -d "$HOME/.kodrik/workspace"
test "$(stat -c %a "$HOME/.kodrik/workspace" 2>/dev/null || stat -f %Lp "$HOME/.kodrik/workspace")" = 700
grep -q '^--user daemon-reload$' "$test_dir/service-calls"
grep -q '^--user enable kodrik-gateway.service$' "$test_dir/service-calls"
if grep -Eq ' (start|restart) ' "$test_dir/service-calls"; then
    echo 'Installer must not interrupt a gateway' >&2; exit 1
fi
install_package --service
if [ -n "${TEST_UNIT_OUTPUT:-}" ]; then cp "$unit" "$TEST_UNIT_OUTPUT"; fi
if [ -n "${TEST_SYSTEMCTL:-}" ]; then
    if "$TEST_SYSTEMCTL" --user show-environment >/dev/null 2>&1; then
        (
            # Use the generated policy, overriding only paths for a disposable process.
            name="kodrik-installer-check-$$.service"
            runtime_unit="$XDG_RUNTIME_DIR/systemd/user/$name"
            mkdir -p "$(dirname "$runtime_unit")"
            trap '"$TEST_SYSTEMCTL" --user stop "$name"; rm -f "$runtime_unit"; "$TEST_SYSTEMCTL" --user daemon-reload' EXIT
            cp "$unit" "$runtime_unit"
            printf '\n[Service]\nExecStart=\nExecStart=/usr/bin/true\nWorkingDirectory=/tmp\n' >> "$runtime_unit"
            "$TEST_SYSTEMCTL" --user daemon-reload
            "$TEST_SYSTEMCTL" --user start "$name"
            restarted=false
            attempt=0
            while [ "$attempt" -lt 10 ]; do
                if [ "$("$TEST_SYSTEMCTL" --user show "$name" -p NRestarts --value)" -gt 0 ]; then
                    restarted=true; break
                fi
                sleep 1
                attempt=$((attempt + 1))
            done
            [ "$restarted" = true ] || { echo 'Gateway unit did not restart after clean exit' >&2; exit 1; }
        )
    else
        echo 'SKIP: runtime restart test requires a systemd user manager'
    fi
fi
printf '\n# local customization\n' >> "$unit"
cp "$unit" "$test_dir/custom-unit"
reject --service
cmp "$test_dir/custom-unit" "$unit"
install_package
cmp "$test_dir/custom-unit" "$unit"
unchanged
echo 'PASS: Linux installation, updates, preserved state, invalid packages and optional service'
