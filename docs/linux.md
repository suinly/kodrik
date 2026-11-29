# Linux installation and updates

Prebuilt packages target **x86_64 and ARM64 with glibc 2.39 or newer**, built
natively on Ubuntu 24.04. Install the system CA certificates and OpenSSL 3
runtime libraries (`ca-certificates` and `libssl3t64` on Ubuntu 24.04).
Alpine/musl and older glibc versions are not supported by these packages.

Linux downloads become available with the first published release containing
the Linux archives and `install-linux.sh`. Earlier releases, including v0.9.1,
do not contain them. Until then, build from the checkout using the README's
source instructions, plus a C compiler, pkg-config, CMake and OpenSSL development
headers (`build-essential pkg-config cmake libssl-dev` on Ubuntu).

## Install

Run as the user who will use Kodrik. The installer needs `sh`, `curl`, `tar`,
`sha256sum` and standard shell utilities; Rust, Node.js and sudo are not needed
to install a prebuilt package. Download the installer rather than piping it to
a shell, so you can inspect it first:

```sh
curl --fail --location --proto '=https' --proto-redir '=https' \
  --output install-linux.sh \
  https://github.com/suinly/kodrik/releases/latest/download/install-linux.sh
less install-linux.sh
sh install-linux.sh
export PATH="$HOME/.local/bin:$PATH"
kodrik --version
kodrik
```

Add that PATH export to your shell profile if needed. Kodrik's existing first-run
wizard asks for the model, API endpoint and API key and saves a private
`~/.kodrik/config.toml`. See [configuration](configuration.md) to configure
Telegram and/or web chat. No background service starts during installation.

The installer selects the latest published stable release for the machine's
architecture, verifies its archive against that release's SHA256SUMS, checks
the executable version and replaces `~/.local/bin/kodrik` atomically. It refuses
to replace a symlink or directory at that path. A failed download, checksum,
archive or executable check leaves the previous binary intact. An incompatible
glibc or missing runtime library also fails before replacing the old binary.

To select a particular stable release, pass `--version VERSION` (for example,
`--version 1.2.3` once that version has been published with Linux packages).
Both `1.2.3` and `v1.2.3` are accepted. Prereleases are excluded.

## Optional systemd user service

First install and configure Kodrik. Stop any foreground gateway before starting
the background service. Then run:

```sh
sh install-linux.sh --service
systemctl --user start kodrik-gateway.service
systemctl --user status kodrik-gateway.service
journalctl --user -u kodrik-gateway.service -f
```

This option requires an existing configuration and installed binary, systemd
tools (`systemctl` and `systemd-analyze`), and a working systemd user manager.
The installer validates and enables `kodrik-gateway.service` under
`${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/`, without starting or restarting
it. It refuses to overwrite a different or locally customized unit. Install
without `--service` on systems without systemd.

The service works in `~/.kodrik/workspace`, writes logs to the user journal,
and restarts after both failed and successful gateway exits. The latter lets
Kodrik's cooperative restart finish sending its response before restarting.
State remains under `~/.kodrik/`, shared with CLI/TUI.

User services normally follow your user's login lifecycle. On a headless server,
an administrator can enable user lingering with `loginctl enable-linger USER`
if the gateway must start at boot and survive logout. The installer does not
change lingering or request elevated privileges. Check status and journal output
after service changes; an enabled unit alone does not prove that a gateway runs.

## Update and restart

Rerun the installer to update to the latest stable release:

```sh
sh install-linux.sh
kodrik --version
```

Use `--version VERSION` to select an explicit release. Update a downloaded
installer when adopting a new installer version, using the download command
above or a versioned release URL. Installation and updates never overwrite or
delete configuration, credentials, conversation history or user skills.

A running gateway continues using its current executable until restarted.
After finishing active conversations, restart and inspect only your service:

```sh
systemctl --user restart kodrik-gateway.service
systemctl --user show kodrik-gateway.service -p MainPID -p ExecStart -p ActiveState
journalctl --user -u kodrik-gateway.service -n 50 --no-pager
```

When an update is requested through the running gateway, the bundled
`self-update` skill verifies the actual service/process, installs the update,
and uses `kodrik request-restart PID` instead. The gateway sends its final
response and saves its session before exiting; systemd starts the new binary.
A restart request is reported separately from its later confirmation.

To stop and disable the service:

```sh
systemctl --user disable --now kodrik-gateway.service
```

To uninstall, stop the service first, remove its unit and `~/.local/bin/kodrik`,
and run `systemctl --user daemon-reload`. Keep `~/.kodrik/` to preserve your data.

## Release verification

The Linux workflow runs on pull requests and is reused by tagged releases.
Both native architectures build the embedded frontend, run Rust tests, build
the release binary, check its ELF architecture and runtime libraries, and run
the installer suite against that exact executable. Packages contain `kodrik`
and `LICENSE`; release checksums include both Linux archives and the installer.
The existing release workflow publishes a draft only after all platforms pass.
