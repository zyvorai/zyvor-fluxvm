# Install FluxVM

> **Linux release:** [v0.4.35](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/v0.4.35).
> Read its upgrade warnings, and name the version:
> `curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --version 0.4.35`.
> Without `--version` the installer on the docs site resolves GitHub's "latest" release, which is
> [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1), a separate app. Other version numbers in the
> examples on this page have no package.

One command, no sudo, no package manager needed:

```bash
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash
```

On Linux that downloads the release package for your machine from GitHub Releases, **verifies its SHA-256**, unpacks it under
`~/.local/share/fluxvm/<version>` and links the binaries into `~/.local/bin`. Run the same command again to upgrade.
The script is [`scripts/install.sh`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/scripts/install.sh) served
unchanged: read it first with `curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | less` if you like.

> **macOS:** prebuilt macOS tarballs and the Homebrew formula were withdrawn after 0.4.21, so on a Mac the script stops and
> says so. [Build from source](#alternatives-homebrew-source), or use [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1), a separate app with a 30-day trial.

> **Setting up several machines?** `install.sh --server` on the first and `install.sh --join URL` on the others build FluxVM's own fleet
> (no Kubernetes), installing the prerequisites for you: [Cluster quickstart](cluster-quickstart.md).

## Contents

- [Requirements](#requirements)
- [The one-liner, and what it changes](#the-one-liner-and-what-it-changes)
- [Options](#options)
- [Examples](#examples)
- [Install without piping to a shell](#install-without-piping-to-a-shell)
- [Which version has what](#which-version-has-what)
- [Upgrade, pin, roll back, uninstall](#upgrade-pin-roll-back-uninstall)
- [Run the daemon](#run-the-daemon)
- [Connect an agent](#connect-an-agent)
- [Alternatives: Homebrew, source](#alternatives-homebrew-source)
- [Security notes](#security-notes)
- [Troubleshooting](#troubleshooting)

## Requirements

| Host | Package | Needs |
|---|---|---|
| macOS (Apple silicon) | none since 0.4.21 | build from source (below), or use [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1) |
| Linux **x86_64** | `linux-x86_64` | `curl`, `tar`; `libhivex0` and `libsystemd0` (Debian/Ubuntu) or `hivex` and `systemd-libs` (Fedora/RHEL); KVM (`/dev/kvm`) to run VMs. Built on Ubuntu 22.04, so glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+, Fedora, RHEL-family 10); **RHEL/Rocky/Alma 9 (glibc 2.34) is not supported** |
| Linux aarch64 | `linux-aarch64` | as above; cross-compiled on x86_64 by the release workflow and still marked experimental, so a failed aarch64 build does not block the x86_64 package or the release (0.4.20 and 0.4.21 each carry an aarch64 tarball) |
| Intel Macs, Windows, other | none | build from source: `cargo build --release -p fluxctl` (see the [README](https://github.com/zyvorai/zyvor-fluxvm#readme)) |

### Linux distributions

The installer reads `/etc/os-release` (`ID`, then `ID_LIKE`) and uses the matching family. The package itself is the same
glibc build for all of them; the family decides which command installs its two runtime libraries and how the service is set up.

| Family | Matches | Runtime libraries (as root, or the command is printed) | Service |
|---|---|---|---|
| Debian | Debian, Ubuntu, Mint, Pop!_OS, Devuan, Kali, Raspberry Pi OS | `apt-get install -y libhivex0 libsystemd0` | systemd, or OpenRC where the host runs it |
| RHEL | Fedora, RHEL, CentOS Stream, Rocky, Alma, Oracle, Amazon Linux | `dnf` (or `yum`) `install -y hivex systemd-libs` | systemd |
| Arch | Arch, Manjaro, EndeavourOS, CachyOS, Artix | `pacman -S --needed --noconfirm hivex systemd-libs` | systemd, or OpenRC where the host runs it |
| SUSE | openSUSE Leap/Tumbleweed, SLES | `zypper --non-interactive install libhivex0 libsystemd0` | systemd |
| Alpine (musl) | Alpine, postmarketOS | none: the package is built for glibc and will not run; the installer says so and points at the source build | |
| Other | anything else | install the hivex and systemd shared libraries with your package manager (no names are guessed) | systemd, OpenRC, or the command to run by hand |

OpenRC hosts (Gentoo, Artix, Devuan) get `share/openrc/fluxvm` and `fluxvm-agent` installed under `/etc/init.d`; those scripts
are in releases after 0.4.21 and have not been run on a live OpenRC host yet. The glibc floor (2.35) is checked too, so
RHEL-family 9 hosts get a plain message instead of a loader error. The family detection and the commands above are
unit-tested against fake `os-release` files; the package names themselves have not been checked by installing them on a real
host of each family.

The installer checks the platform first and exits with status 2 and the reason if there is no package for it. A release
that does not carry a package for your platform fails the download with the asset name and the releases URL.

## The one-liner, and what it changes

In order, and nothing else:

1. **Find the release.** `latest` is the newest *published* release (drafts are skipped), found by following
   `https://github.com/zyvorai/zyvor-fluxvm/releases/latest`. If that points at another product's release (a `mac-v*`
   tag), the newest `vX.Y.Z` in the GitHub releases API is used; if there is none, the script says so. `--version` pins one.
2. **Download** `fluxvm-<version>-<platform>.tar.gz` and its `.sha256` to a temporary directory.
3. **Verify.** The tarball's SHA-256 must equal the `.sha256` file's. A mismatch, or a checksum file that is not a
   SHA-256, stops the install with nothing written. There is no flag to skip this.
4. **Unpack** to `PREFIX/share/fluxvm/<version>/` and repoint `PREFIX/share/fluxvm/current` at it. Older versions stay,
   which is what makes a rollback one command.
5. **Link** each `bin/*` into `PREFIX/bin`. It replaces only links it made earlier; a real file of yours with the same
   name is left alone and reported.
6. **Check dependencies** (macOS: install `hivex` with Homebrew if the package links it and it is missing, unless
   `--no-deps`; Linux: report missing shared libraries and the packages that provide them).
7. **Optionally** (only when you ask) install a service and wire an MCP client.

It writes nothing outside `PREFIX` (default `~/.local`) except what `--service` and `--client` do. It does **not** edit
your shell startup files: if `~/.local/bin` is not on your `PATH` it prints the line to add.

## Options

Pass them after `bash -s --`:

```bash
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --version 0.4.11 --client claude-code
```

| Option | Meaning |
|---|---|
| `--version X`, `--version latest` | Install release `X` (a leading `v` is accepted). Default: latest published. |
| `--prefix DIR` | Install under `DIR` instead of `~/.local` (it needs to be writable by you; for a system-wide prefix run the script as a user that may write there). |
| `--service` | macOS: run `fluxctl service install` (a LaunchAgent that starts at login) and wait for `/healthz`. Linux: set up the daemon under systemd or OpenRC, whichever the host runs. As root it does it; otherwise it prints the exact `sudo` commands and runs none of them. An existing `/etc/fluxvm.toml` is never overwritten. |
| `--agent` | Linux, with `--service`: also run the fleet node agent (`fluxvm-agent node`) as a service. Needs the four options below; the token is copied to `/etc/fluxvm/agent.token` (mode 0600) and passed to the agent as a file, never on a command line. On a Mac use `fluxctl node-agent install`. |
| `--central URL`, `--node-name NAME`, `--advertise-url URL`, `--token-file FILE` | The central registry, this node's name (lowercase letters, digits, dashes, dots), the address central reaches this node's daemon on (not a loopback one), and the fleet or join token. All four are checked before anything is downloaded. |
| `--detect` | Print what the installer found (distro family, package manager, init system, libc) and stop. Useful in a bug report. |
| `--client NAME` | After installing, run `fluxctl mcp install NAME --allow-write` (`claude-code`, `codex`, `gemini`, `cursor`, `vscode`, ...). |
| `--no-deps` | Do not try to install the runtime library. |
| `--brew` | macOS: runs `brew install zyvorai/tap/fluxvm`. The formula was withdrawn after 0.4.21, so this does not give you a current FluxVM. |
| `--uninstall` | Remove what this script installed. Combine with `--prefix` and `--brew` as you installed. |
| `--dry-run` | Print the asset URL and what would run, then stop. Touches nothing, downloads nothing. |
| `-h`, `--help` | Usage. |

Environment: `FLUXVM_OS_RELEASE`, `FLUXVM_INIT` (`systemd`, `openrc` or `none`) and `FLUXVM_GLIBC_VERSION` override what is detected on
Linux (containers, tests). `FLUXVM_RELEASE_BASE` points the installer at a mirror of the releases layout
(`<base>/download/v<ver>/<asset>`), or at `file:///path` for an offline install.

Exit status: `0` success; `1` failed (download, checksum, service); `2` unsupported platform or missing tool;
`64` bad usage.

## Examples

```bash
# see what it would do
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --dry-run

# install, start the daemon at login, and give Claude Code the tools
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --service --client claude-code

# pin a version, into a project-local prefix
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --version 0.4.11 --prefix "$PWD/.fluxvm"
PATH="$PWD/.fluxvm/bin:$PATH" fluxctl --version

# offline, from a directory you populated with download/v0.4.11/<asset> and <asset>.sha256
FLUXVM_RELEASE_BASE=file:///srv/fluxvm-mirror bash install.sh --version 0.4.11
```

## Install without piping to a shell

Everything the script does, by hand (Linux x86_64 shown; use `linux-aarch64` on ARM). `V` has to be a published release:

```bash
V=0.4.11
A=fluxvm-$V-linux-x86_64.tar.gz
B=https://github.com/zyvorai/zyvor-fluxvm/releases/download/v$V
curl -fLO $B/$A && curl -fLO $B/$A.sha256
sha256sum -c $A.sha256                 # -> "$A: OK"
mkdir -p ~/.local/share/fluxvm && tar -xzf $A -C ~/.local/share/fluxvm
ln -sfn fluxvm-$V-linux-x86_64 ~/.local/share/fluxvm/current
mkdir -p ~/.local/bin && for f in ~/.local/share/fluxvm/current/bin/*; do ln -sfn "$f" ~/.local/bin/; done
fluxctl --version
```

(The installer unpacks into `.../<version>` rather than the package's own directory name; the layout inside is the
same.)

## Which version has what

The one-liner installs the newest **published** engine release. Check the
[releases page](https://github.com/zyvorai/zyvor-fluxvm/releases) first: a version in this table can be installed only if it
is listed there with a `linux-*` tarball. The history, up to 0.4.21:

| Release | Has |
|---|---|
| `0.4.7` and earlier | sandboxes, snapshots, fork, speculative execution, MCP, the fleet. **No `fluxctl agent`.** |
| `0.4.8` and `0.4.9` | agent sessions: enforced filesystem policy, scoped tokens, supervised jobs, approvals, per-session HTTP rules, budgets, resumable transfer, fork/evaluate/promote. See the [session guide](agent-sessions-guide.md). |
| `0.4.10` | host_gpu / `fluxctl infer`, QMP under short `run_dir`, Linux package in `ubuntu:22.04`. macOS asset was re-uploaded for notarization and hivex Hardened Runtime.
| `0.4.11` | clean cut of the above: Developer ID **notarized** macOS package with Homebrew `libhivex` load fixed; speculate egress from network policy. |
| `0.4.12` to `0.4.18` | see the [CHANGELOG](../CHANGELOG.md): Studio, Kubernetes on a Mac, Linux tarballs with `.deb`/`.rpm` packages. |
| `0.4.19` | published **without** Linux packages (the pin check failed; see [releasing](linux-package.md#releasing-the-guestkit-pin)). Use 0.4.20 or 0.4.18 on Linux. |
| `0.4.20` | the first release with Linux packages since 0.4.18: tarballs, `.deb` and `.rpm` for x86_64 and aarch64, and the macOS arm64 tarball. No runtime changes since 0.4.19. |
| **`0.4.21`** (current) | security patch: mTLS identity taken from the verified client certificate (`tls.trust_proxy_headers` opt-in for proxies; [compatibility notes](auth-oidc-mtls.md#upgrading-to-0421)), guest-agent pre-auth read bounds ([limits](vsock-agent.md#request-limits)), `Cargo.lock` refreshed for guestkit v1.2.9. The last release that carries `.deb` and `.rpm` next to the tarballs. |
| after `0.4.21` (on `main`) | Linux releases ship the tarball only; `fluxvm-bootstrap` defaults to tarball mode. No runtime change by itself. |

Check what you have:

```bash
fluxctl --version
fluxctl agent --help        # "unrecognized subcommand 'agent'" means a release without sessions
```

If you are on something older than 0.4.8 and need sessions immediately, build from source (below) or pin `--version 0.4.21`.

## Upgrade, pin, roll back, uninstall

```bash
# upgrade: run the installer again (idempotent; the old version is kept)
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash

# pin or roll back: the version you want is already on disk, so this is a relink
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --version 0.4.10

# list what is installed, and free space
ls ~/.local/share/fluxvm            # 0.4.10  0.4.11  current
rm -rf ~/.local/share/fluxvm/0.4.10  # only a version `current` does not point at

# uninstall
curl -fsSL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --uninstall
```

Re-running the installer on Linux does not touch the systemd service: after an upgrade copy the new `bin/fluxctl` to where the unit
runs it (`/usr/local/bin/fluxctl`), install the new unit (`sudo install -m 0644 ~/.local/share/fluxvm/current/share/systemd/fluxvm.service /etc/systemd/system/ && sudo systemctl daemon-reload`) and `sudo systemctl restart fluxvm` (the unit uses `KillMode=process` and `RuntimeDirectoryPreserve=yes`, so running VMs and their control sockets are left alone).
For many nodes use the pull installer instead ([fleet-install.md](fleet-install.md)).

`--uninstall` removes the links it created and `~/.local/share/fluxvm`, and stops the LaunchAgent on macOS. **VM images and
state are never touched** (`~/Library/Application Support/FluxVM` on a Mac): delete them yourself to reclaim the space.

## Run the daemon

Signing in to Studio, API tokens and reaching the daemon from another machine: [studio-access.md](studio-access.md).

The binaries are a CLI, a daemon and an MCP server in one (`fluxctl`). For a quick try you need no daemon: `fluxctl run`
starts a throwaway VM. For the API and for agents you want it running:

| Where | How |
|---|---|
| macOS | `curl ... \| bash -s -- --service`, or `fluxctl service install` later. It is a LaunchAgent (starts at login) and needs a logged-in session for snapshots. `fluxctl service status`, `fluxctl service uninstall`. Check: `curl -s http://127.0.0.1:7788/healthz` |
| Linux | `curl ... \| sudo bash -s -- --service` (systemd or OpenRC), or by hand: install the unit the package ships: `sudo install -m 0755 ~/.local/share/fluxvm/current/bin/fluxctl /usr/local/bin/`, `sudo install -m 0644 ~/.local/share/fluxvm/current/share/config.example.toml /etc/fluxvm.toml`, `sudo install -m 0644 ~/.local/share/fluxvm/current/share/systemd/fluxvm.service /etc/systemd/system/`, then `sudo systemctl daemon-reload && sudo systemctl enable --now fluxvm`. The daemon loads its eBPF objects from `/usr/lib/fluxvm/bpf` by default, and the installer does not put them there: `sudo mkdir -p /usr/lib/fluxvm && sudo cp -r ~/.local/share/fluxvm/current/lib/bpf /usr/lib/fluxvm/` ([linux-package.md](linux-package.md#installing)). Host preparation (QEMU, Cloud Hypervisor, a bridge): `scripts/bootstrap-host.sh` |

If you installed with Homebrew, use `brew services` and not `fluxctl service install`: both register a LaunchAgent for the
same port ([install-macos.md](install-macos.md#2-start-the-daemon)).

## Connect an agent

```bash
fluxctl mcp install claude-code --allow-write       # or: codex, gemini, cursor, vscode; --dry-run prints the change
fluxctl mcp status
```

For an agent you do not fully trust, do not hand it the admin credential: mint a scoped token for one session and give
the agent that (see [session tokens](agent-sessions-guide.md#4-letting-an-agent-use-a-session-safely)).

## Alternatives: Homebrew, source

**Homebrew and macOS tarballs** are not published. On a Mac, build from source (below) or use
[FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1).

**Linux:** a release will ship tarballs only (`fluxvm-<version>-linux-<x86_64|aarch64>.tar.gz`, each with a `.sha256`); `.deb` and `.rpm`
packages are no longer built. **None is published today**, so the download commands in this block do not work yet.

```bash
V=0.4.21; B=https://github.com/zyvorai/zyvor-fluxvm/releases/download/v$V
curl -fsSLO $B/fluxvm-$V-linux-x86_64.tar.gz && curl -fsSLO $B/fluxvm-$V-linux-x86_64.tar.gz.sha256
sha256sum -c fluxvm-$V-linux-x86_64.tar.gz.sha256 && tar -xzf fluxvm-$V-linux-x86_64.tar.gz   # unpacking installs nothing
```

Needs glibc 2.35 or newer, so Rocky/Alma 9 are not supported. Steps to install the unpacked tree and the service, the layout, and
upgrade rules (including moving a node that was installed from a `.deb` or `.rpm`): [The Linux package](linux-package.md#installing).

**From source** (any Linux, or a Mac when you need unreleased work). You need a Rust toolchain and the sibling
`guestkit` checkout the build path-depends on:

```bash
git clone https://github.com/zyvorai/zyvor-fluxvm
git clone https://github.com/zyvorai/zyvor-guestkit guestkit   # the directory must be named guestkit
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"   # the pinned tag
cd zyvor-fluxvm
# macOS: xcode-select --install && brew install hivex
# Linux (Debian/Ubuntu): sudo apt-get install -y git curl build-essential pkg-config libsystemd-dev libhivex-dev clang llvm libbpf-dev linux-libc-dev
cargo build --release -p fluxctl
target/release/fluxctl --version
```

On Linux, to run the daemon from this build, also build the eBPF objects and install them with the unit. The default
dataplane is eBPF and required, so without the objects the daemon starts and `/healthz` answers, but `/readyz` answers
503 (`missing BPF object /usr/lib/fluxvm/bpf/fluxvm_tc.bpf.o`):

```bash
sudo ./scripts/bootstrap-host.sh vmbr0                       # QEMU, Cloud Hypervisor, Firecracker, a bridge
./scripts/build-ebpf.sh                                      # writes dist/bpf/
sudo install -m 0755 target/release/fluxctl /usr/local/bin/fluxctl
sudo mkdir -p /usr/lib/fluxvm/bpf && sudo cp dist/bpf/*.o /usr/lib/fluxvm/bpf/
sudo install -m 0644 config.example.toml /etc/fluxvm.toml     # only if you have none
sudo install -m 0644 packaging/systemd/fluxvm.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now fluxvm
curl -i http://127.0.0.1:7788/readyz                          # 200 when ready
```

On a Mac the build also builds and ad hoc signs the `vz` runner.
[Getting started](getting-started.md) has the Linux host preparation.

## Security notes

- **Integrity, not provenance.** The checksum comes from the same release as the tarball, so it catches a corrupted or
  truncated download, a broken mirror, and a swapped tarball, but not a compromised release. For provenance on macOS see
  [macos-signing.md](macos-signing.md) (Developer ID signing and notarization are used when the signing secrets are
  configured; otherwise the package is ad hoc signed, which is all Virtualization.framework needs to run).
- **HTTPS only.** The default base is `https://github.com`; `curl -f` fails on any HTTP error rather than saving an error
  page. Nothing is fetched from anywhere else.
- **No privilege.** The script never calls `sudo`. The Linux service steps are printed for you to run.
- **No telemetry.** It makes the downloads above and, with `--service` or `--client`, talks to `127.0.0.1`.
- **Reversible.** `--uninstall` removes exactly what was created; `--dry-run` shows the plan first.

## Troubleshooting

| You see | Cause and fix |
|---|---|
| `No FluxVM package for Linux/riscv64` / `Apple silicon only (found x86_64)` | There is no package for this CPU. Build from source. |
| `Download failed ... may not have a package for linux-x86_64` | The release has no Linux asset (releases before the Linux workflow, 0.4.19, or a draft). Pick a newer `--version`, or build from source. |
| `Could not reach .../releases/latest` | No network, a proxy, or no published release. Set `HTTPS_PROXY`, or pass `--version`. |
| `Checksum mismatch ... Nothing was installed.` | The download was altered or truncated. Run it again; if it repeats, do not use that release and report it. |
| `fluxctl: command not found` | `~/.local/bin` is not on `PATH`. Add `export PATH="$HOME/.local/bin:$PATH"` to your shell profile, or open a new shell. |
| `dyld: Library not loaded: .../libhivex.dylib` | `brew install hivex` (the installer does it unless `--no-deps`). |
| `error while loading shared libraries: libhivex.so.0` | `sudo apt-get install libhivex0` (Debian/Ubuntu) or `sudo dnf install hivex` (Fedora). |
| `version 'GLIBC_2.3x' not found` | The package needs glibc 2.35 or newer; the host is older. Upgrade the OS, or build from source. |
| `unrecognized subcommand 'agent'` | You installed a release older than the session work. Install a newer one, or build from source. |
| `skipped fluxctl: ... exists and is not a link` | A real file of yours is in the way. Move it, or use another `--prefix`. |
| The macOS daemon does not answer on `7788` | `fluxctl service status`; `tail ~/Library/Logs/fluxvm.log` (under Homebrew: `/opt/homebrew/var/log/fluxvm.log`); make sure only one of `brew services` and `fluxctl service install` is in use. |
| VMs will not start on a Mac | Virtualization needs a logged-in, unlocked session for some features; see [install-macos.md](install-macos.md#troubleshooting). |
