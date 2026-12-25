# Install FluxVM

The Linux install guide, from a fresh host to a first VM, plus the installer reference. On a Mac, see
[Getting started: Mac](getting-started.md#mac). Short path: [Getting started](getting-started.md).

> **Linux release:** [v0.4.36](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/v0.4.36) (x86_64 and aarch64) is the newest published
> engine release. Name the version when you install: `--version 0.4.36`. Without `--version` the installer follows GitHub's
> "latest" release; if that is a [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1) tag (a separate
> app), it falls back to the newest `vX.Y.Z` release. `main` is ahead of the release: see *Unreleased* in the
> [CHANGELOG](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md).

> **Requires FluxVM 0.4.36 or newer** for `fluxctl user`, `fluxctl token` and Studio password
> sign-in. The older v0.4.35 fails with `unrecognized subcommand 'user'` (clean-room run, 2026-12). See
> [Which version has what](#which-version-has-what).

> **The install URL.** `https://zyvorai.github.io/zyvor-fluxvm/install.sh` (the documentation site) and the
> `raw.githubusercontent.com` URL used on this page both serve the installer:
>
> ```bash
> curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash
> ```
>
> The script served from `main` can be newer than the v0.4.36 release; read it first (`curl -fsSL ... | less`).

## Contents

- [Requirements](#requirements)
- [Install on a fresh Linux host](#install-on-a-fresh-linux-host)
- [If doctor or readyz complains](#if-doctor-or-readyz-complains)
- [Your first VM and the egress default](#your-first-vm-and-the-egress-default)
- [AppArmor](#apparmor)
- [First admin, TLS and publishing, tokens](#first-admin-tls-and-publishing-tokens)
- [Linux distributions](#linux-distributions)
- [The one-liner, and what it changes](#the-one-liner-and-what-it-changes)
- [Options](#options)
- [Examples](#examples)
- [Install without piping to a shell](#install-without-piping-to-a-shell)
- [Which version has what](#which-version-has-what)
- [Upgrade, pin, roll back, uninstall](#upgrade-pin-roll-back-uninstall)
- [Run the daemon](#run-the-daemon)
- [Connect an agent](#connect-an-agent)
- [Alternatives: source](#alternatives-source)
- [Security notes](#security-notes)
- [Troubleshooting](#troubleshooting)

## Requirements

| | Needs |
|---|---|
| **OS and glibc** | Linux with glibc 2.35 or newer: Ubuntu 22.04+, Debian 12+, Fedora, RHEL-family 10. The tarball is built on Ubuntu 22.04. **RHEL/Rocky/Alma 9 (glibc 2.34) is not supported**; Alpine (musl) is not supported |
| **CPU** | **x86_64 with `/dev/kvm`** to run VMs (check: `ls -l /dev/kvm`; nested virtualisation works, the clean-room run used it). **aarch64 is experimental**: the release workflow cross-compiles it and a failed aarch64 build does not block a release |
| **RAM and disk** | No minimum has been measured. The clean-room host was 4 vCPU, 10 GB RAM and 60 GB disk and ran FluxVM, a nested VM, k3s and Kairon. Plan for the guests you want plus a few GB of host headroom; images (a Debian 13 cloud image is about 340 MB) and VM disks live under `/var/lib/fluxvm` |
| **Privileges** | root (`sudo`) for the service, `/etc/fluxvm.toml`, `/var/lib/fluxvm`, QEMU and the eBPF dataplane |
| **Tools** | `curl`, `tar`; `libhivex0` and `libsystemd0` (Debian/Ubuntu) or `hivex` and `systemd-libs` (Fedora/RHEL); for VMs on x86_64: `qemu-system-x86`, `qemu-utils`, `cloud-image-utils` |
| **Mac** | Apple silicon, build from source (macOS 14+ to run, Xcode 27 SDK to build the runner) or the separate app (macOS 27). No prebuilt macOS engine package and no Homebrew formula: [getting-started](getting-started.md#mac) |
| Intel Macs, Windows | no package. The `vz` backend needs Apple silicon |

| Port | What | Reachable from |
|---|---|---|
| **7788** | the node daemon: REST API, Studio at `/console/` (`listen`, default `127.0.0.1:7788`) | this host only, unless you publish it |
| **7799** | `fluxvm-agent central`, the fleet registry (only if you run a fleet) | the nodes or Macs that join it |
| **443** (and 80 for Let's Encrypt) | a reverse proxy in front of Studio and the API (`fluxctl studio publish --mode proxy`, Caddy or nginx) | the networks you allow |
| **8443 / 9443** | a Kubernetes Gateway listener (`--mode gateway`). A second Gateway cannot use a port another holds (`8443` is a common clash), so publish picks the first free port from **9443**, or the one you pass with `--port` | the networks you allow |
| 2222 (example) | the SSH forward in `examples/qemu.json` | `127.0.0.1` |

Nothing other than the daemon's own port is opened by the installer.

## Install on a fresh Linux host

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE).
> Under the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md), you
> may evaluate for 60 days on any number of nodes (no production use) and use up to 3 nodes, production
> included, without an Order; beyond that, subject to its terms (section 2), a paid Order is required. See [NOTICE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/NOTICE).


These are the steps a stranger followed on a **fresh Ubuntu 24.04 VM** (FluxVM 0.4.36, 4 vCPU, 10 GB, nested KVM),
with what went wrong and what fixed it. Where the installer from `main` already does a step, it is a no-op.

```bash
# 1. Package lists: a fresh cloud image has none, and the dependency install fails with "Unable to locate package"
sudo apt-get update

# 2. The installer, as root, with the systemd service
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --service --yes --version 0.4.36
```

Check the result:

```bash
sudo systemctl status fluxvm --no-pager
curl -s http://127.0.0.1:7788/healthz          # liveness: the process is up
curl -s http://127.0.0.1:7788/readyz           # readiness: eBPF objects loaded, dataplane OK; no token needed
sudo fluxctl --config /etc/fluxvm.toml doctor  # "Is this host ready?" with a fix for each problem
```

`/healthz` answering does not mean the host is ready. On a clean run `/readyz` was `ok:false` with
`missing BPF object /usr/lib/fluxvm/bpf/fluxvm_tc.bpf.o` until the eBPF objects were copied, and `doctor` was red for
QEMU until it was installed. That is the next section.

### If doctor or readyz complains

> **You should not need this block.** The installer from `main` (used with 0.4.36 in a second clean-room run) runs
> `apt-get update`, installs QEMU, copies the eBPF objects and fetches the base image. The older 0.4.35-era installer
> copied only the binary, the config and the unit. If `doctor` and `/readyz` are green, skip it.

| You see | Fix (verified in the clean-room run) |
|---|---|
| `/readyz` is `ok:false`: `missing BPF object /usr/lib/fluxvm/bpf/fluxvm_tc.bpf.o` | The tarball ships the objects in `lib/bpf` (19 files). Copy them, then restart: `sudo sh -c 'mkdir -p /usr/lib/fluxvm/bpf && cp ~/.local/share/fluxvm/current/lib/bpf/*.o /usr/lib/fluxvm/bpf/'` and `sudo systemctl restart fluxvm`. Use `sudo sh -c '...'`: a bare `sudo cp .../*.o` fails because the glob is expanded by your unprivileged shell. If the installer ran as root its tree is under `/root/.local/share/fluxvm/current`: use that path in the `sh -c` |
| `doctor` red: `qemu-system-x86`, `qemu-utils`, `cloud-image-utils` missing | `sudo apt-get install -y qemu-system-x86 qemu-utils cloud-image-utils`, then `sudo systemctl restart fluxvm`. It takes minutes on a fresh guest. The current installer installs these itself (`--yes` accepts without asking, `--no-deps` skips them) |
| `apt-get install libhivex0`: `Unable to locate package` | `sudo apt-get update`, then run the installer again (it is safe to re-run) |
| `fluxctl did not run` right after the installer | the library install failed (line above). Fix it, re-run the installer |

After these, `/readyz` returned `ok=true` with the dataplane OK and `doctor` was yellow only.

### Get a base image

The installer fetches the Debian 13 base image into `/var/lib/fluxvm/images`, checked against Debian's `SHA512SUMS`, when
it runs as root with `--service` (or with `--server` or `--join`), as in step 2 above. Otherwise it prints `No base image was
fetched` with the command to run. (In the first clean-room run, with an older installer, nothing was downloaded and no
warning was printed.) `fluxctl image` only pulls OCI registry images. If
`/var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2` is missing, fetch it yourself (340 MB, about 40 s in that run):

```bash
sudo mkdir -p /var/lib/fluxvm/images
sudo curl -fL -o /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 \
  https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2
```

Other images (Ubuntu 24.04 cloud image, Fedora) work the same way in principle; only Debian 13 was run. For
`fluxctl exec` and `ping` you need the guest agent in the image: [guest images](guest-images.md).

## Your first VM and the egress default

```bash
sudo env HOME=$HOME fluxctl --config /etc/fluxvm.toml run /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 \
  --name first -l guide -- uname -a
```

`sudo env HOME=$HOME` is needed so the root process finds your SSH key; `--config /etc/fluxvm.toml` is needed to use the
daemon's configuration. In the clean-room run (nested KVM) this booted Debian 13, ran the command, exited 0 and deleted
the VM.

With a JSON spec instead:

```bash
sudo install -m 0644 my-vm.json /var/lib/fluxvm/my-vm.json       # NOT under /home: see AppArmor below
sudo fluxctl --config /etc/fluxvm.toml create --spec /var/lib/fluxvm/my-vm.json
```

**User-mode guests have no outbound internet by default.** The node default egress mode is `loopback`: only
`127.0.0.0/8` and `::1` leave the VM's QEMU process, so the guest cannot reach the network (not even ping), cloud-init
`packages:` fail, and port forwards answer only from this host. Open it, per VM:

```bash
# one VM, running or not
curl -s -X PUT http://127.0.0.1:7788/v1/vms/ID/network/egress -H 'Content-Type: application/json' -d '{"mode":"open"}'
# in the spec, from the first boot
#   "egress": {"mode": "open"}
# every VM without a policy of its own (the node default)
sudo fluxctl --config /etc/fluxvm.toml network egress-set-defaults --mode open
# or in /etc/fluxvm.toml, [sandbox.dataplane] qemu_egress_mode = "open"   (then restart)
```

Add `-H "Authorization: Bearer $TOKEN"` to the `curl` once tokens or users exist. Prefer an allow list to `open` for
anything real (`network egress-set ID --mode allowlist --allow 0.0.0.0/0:tcp/443`). Modes, order of precedence and how to
see what was refused: [QEMU egress](qemu-egress.md). The clean-room log confirms the `loopback` default and the lack of
internet; the `PUT` call and the CLI forms are from the docs and were not re-run.

## AppArmor

On Ubuntu the `fluxctl` AppArmor profile (`deploy/apparmor/fluxvm`, installed by `scripts/bootstrap-host.sh` where AppArmor
is present) is enforced for `sudo fluxctl`.

- **Root cannot read files under `/home`.** `sudo fluxctl create --spec ~/spec.json` fails with a bare `Permission denied`
  (clean-room run). Put specs and anything root-run `fluxctl` must read in `/var/lib/fluxvm` or `/etc`:
  `sudo install -m 0644 my-vm.json /var/lib/fluxvm/my-vm.json`.
- **The daemon's own profile is optional.** To confine the systemd service with the `fluxvm` profile, install the profile
  and the drop-in that ships in the repository, `packaging/systemd/fluxvm.service.d/apparmor.conf`
  (`[Service]` / `AppArmorProfile=fluxvm`):

  ```bash
  sudo install -m 0644 deploy/apparmor/fluxvm /etc/apparmor.d/fluxvm
  sudo apparmor_parser -r /etc/apparmor.d/fluxvm
  sudo install -d /etc/systemd/system/fluxvm.service.d
  sudo install -m 0644 packaging/systemd/fluxvm.service.d/apparmor.conf /etc/systemd/system/fluxvm.service.d/apparmor.conf
  sudo systemctl daemon-reload && sudo systemctl restart fluxvm
  ```

  The same `/home` limit applies to the daemon. The drop-in and these steps come from the repository files and
  [deploy/apparmor/README.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/deploy/apparmor/README.md); they were
  not part of the clean-room run (not verified). Denials show in `journalctl -k | grep apparmor=` and `dmesg`.

## First admin, TLS and publishing, tokens

> **Requires FluxVM 0.4.36 or newer** for everything in this section that uses
> `fluxctl user` or `fluxctl token`. Published v0.4.35 has neither.

**First admin.** There is no default user or password. On the host that runs the daemon:

```bash
printf '%s\n' "$PASSWORD" | sudo fluxctl --config /etc/fluxvm.toml user add alice --role admin   # stdin when not a tty
# or without a script: sudo fluxctl --config /etc/fluxvm.toml user add alice --role admin   (hidden prompt, twice)
sudo systemctl restart fluxvm                                                                    # once, after the first user
```

(`$PASSWORD` comes from your own secret store; never put one on a command line or in shell history. 12 characters
minimum.) After the restart, anonymous `/v1/vms` returned 401, `login` returned 200 and the cookie worked, over
loopback (clean-room run, with a fluxctl built from `main`). Everything about sign-in, sessions and lockout:
[Studio access](studio-access.md#local-sign-in). Then open `http://127.0.0.1:7788/console/` (or an
[ssh tunnel](studio-access.md#a-ssh-tunnel-the-default-recommendation) from your laptop).

**TLS and publishing.** The daemon listens on loopback. To reach it from other machines, use an ssh tunnel, or put TLS in
front: `fluxctl studio publish --mode proxy --host studio.example.com --allow-cidr 203.0.113.0/24` prints the plan and
changes nothing; add `--apply` (as root) to do it. Direct TLS in the daemon (`[tls] cert`, `key`, optional `client_ca`)
is also possible. The daemon refuses to start when users exist, `listen` is not loopback and neither `[tls]` nor
`auth.trusted_proxy` is set. All of it, with firewall notes: [Studio access](studio-access.md#remote-access) and
[public access](public-access.md). Publishing was not exercised in the clean-room run (not verified here).

**Tokens** (scripts, CI, other programs on the host):

```bash
sudo fluxctl --config /etc/fluxvm.toml token create ci --role admin            # value printed once on stdout
sudo fluxctl --config /etc/fluxvm.toml token create kairon --role admin --kube-secret kairon-system/fluxvm-token
sudo fluxctl --config /etc/fluxvm.toml token list                              # names and roles, never values
sudo systemctl restart fluxvm                                                  # tokens are read at start
```

`--kube-secret NS/NAME[:KEY]` also stores the value in a Kubernetes Secret (it ran in the clean-room run, creating the
Secret Kairon read). Once a token or user exists, **every** request needs a credential, loopback included, so give
programs that call the daemon a token before you turn sign-in on. More: [API tokens](studio-access.md#api-tokens).

## Linux distributions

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

Pass them after `bash -s --`.

> **On a Mac the script no longer installs anything.** No macOS package is published, so an install (with or without
> `--service`, `--client` or `--brew`) stops and points you at [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1)
> or a source build ([Mac quickstart](mac-quickstart.md)). `--uninstall` still removes an earlier install.

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --version 0.4.36 --client claude-code
```

| Option | Meaning |
|---|---|
| `--version X`, `--version latest` | Install release `X` (a leading `v` is accepted). Default: latest published. |
| `--prefix DIR` | Install under `DIR` instead of `~/.local` (it needs to be writable by you; for a system-wide prefix run the script as a user that may write there). |
| `--service` | Linux: set up the daemon under systemd or OpenRC, whichever the host runs. As root it does it; otherwise it prints the exact `sudo` commands and runs none of them. An existing `/etc/fluxvm.toml` is never overwritten. |
| `--agent` | Linux, with `--service`: also run the fleet node agent (`fluxvm-agent node`) as a service. Needs the four options below; the token is copied to `/etc/fluxvm/agent.token` (mode 0600) and passed to the agent as a file, never on a command line. On a Mac use `fluxctl node-agent install`. |
| `--central URL`, `--node-name NAME`, `--advertise-url URL`, `--token-file FILE` | The central registry, this node's name (lowercase letters, digits, dashes, dots), the address central reaches this node's daemon on (not a loopback one), and the fleet or join token. All four are checked before anything is downloaded. |
| `--detect` | Print what the installer found (distro family, package manager, init system, libc) and stop. Useful in a bug report. |
| `--client NAME` | After installing, run `fluxctl mcp install NAME --allow-write` (`claude-code`, `codex`, `gemini`, `cursor`, `vscode`, ...). |
| `--no-deps` | Do not try to install the runtime library. |
| `--brew` | macOS: only useful with `--uninstall`, for an install made with Homebrew before the formula was withdrawn after 0.4.21. |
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
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --dry-run

# install, start the daemon at login, and give Claude Code the tools
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --service --client claude-code

# pin a version, into a project-local prefix
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --version 0.4.36 --prefix "$PWD/.fluxvm"
PATH="$PWD/.fluxvm/bin:$PATH" fluxctl --version

# offline, from a directory you populated with download/v0.4.36/<asset> and <asset>.sha256
FLUXVM_RELEASE_BASE=file:///srv/fluxvm-mirror bash install.sh --version 0.4.36
```

## Install without piping to a shell

Everything the script does, by hand (Linux x86_64 shown; use `linux-aarch64` on ARM). `V` has to be a published release:

```bash
V=0.4.36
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

The installer installs the newest **published** engine release. Check the
[releases page](https://github.com/zyvorai/zyvor-fluxvm/releases) first: a version can be installed only if it is listed
there with a `linux-*` tarball. On 2026-12-25 the releases page listed Linux tarballs for 0.4.27 to 0.4.31 and
0.4.33 to 0.4.36, and no older engine release.

| You run | What it has | What it lacks |
|---|---|---|
| **0.4.35** (published 2026-12-16) | the daemon, `fluxctl run/create/exec`, `doctor`, `/readyz`, Network Fabric, QEMU egress filter, Studio (token sign-in), agent sessions, MCP | `fluxctl user`, `fluxctl token`, `token create --kube-secret`: `unrecognized subcommand 'user'` (clean-room run). The Studio changes listed under *0.4.36* in the [CHANGELOG](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md) (password sign-in, persistent sessions, "Your sessions", the setup guide, Home tiles) |
| **0.4.36 or newer** (published 2026-12-18) | everything above, plus `fluxctl user add/list/remove/passwd`, `fluxctl token list/create/rotate/revoke` (with `--kube-secret`), Studio password sign-in, sessions that survive a restart (`auth.persist_sessions`), "Your sessions" / "Sign out other devices", the first-run setup guide, the "FluxVM is restarting, retrying..." banner | |
| building `main` yourself | the same as the newest release plus whatever came after it | may change before release |
| 0.4.22 to 0.4.34 | see the [CHANGELOG](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md); 0.4.27 to 0.4.31, 0.4.33 and 0.4.34 have published Linux tarballs | |
| 0.4.21 | last release with `.deb` and `.rpm`; last Homebrew package; the engine bundled in FluxVM for Mac 0.1.1 | |

Everything in these docs that needs a feature from the second row says **Requires FluxVM 0.4.36 or newer**.

History up to 0.4.21 (these releases are no longer listed on the releases page, so they cannot be installed with `--version`):

| Release | Has |
|---|---|
| `0.4.7` and earlier | sandboxes, snapshots, fork, speculative execution, MCP, the fleet. **No `fluxctl agent`.** |
| `0.4.8` and `0.4.9` | agent sessions: enforced filesystem policy, scoped tokens, supervised jobs, approvals, per-session HTTP rules, budgets, resumable transfer, fork/evaluate/promote. See the [session guide](agent-sessions-guide.md). |
| `0.4.10` | host_gpu / `fluxctl infer`, QMP under short `run_dir`, Linux package in `ubuntu:22.04`. macOS asset was re-uploaded for notarization and hivex Hardened Runtime. |
| `0.4.11` | clean cut of the above: Developer ID **notarized** macOS package with Homebrew `libhivex` load fixed; speculate egress from network policy. |
| `0.4.12` to `0.4.18` | see the [CHANGELOG](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md): Studio, Kubernetes on a Mac, Linux tarballs with `.deb`/`.rpm` packages. |
| `0.4.19` | published **without** Linux packages (the pin check failed; see [releasing](linux-package.md#releasing-the-guestkit-pin)). |
| `0.4.20` | the first release with Linux packages since 0.4.18: tarballs, `.deb` and `.rpm` for x86_64 and aarch64, and the macOS arm64 tarball. |
| `0.4.21` | security patch: mTLS identity taken from the verified client certificate (`tls.trust_proxy_headers` opt-in for proxies; [compatibility notes](auth-oidc-mtls.md#upgrading-to-0421)), guest-agent pre-auth read bounds ([limits](vsock-agent.md#request-limits)). The last release that carries `.deb` and `.rpm`. |
| after `0.4.21` | Linux releases ship the tarball only; `fluxvm-bootstrap` defaults to tarball mode. |

Check what you have:

```bash
fluxctl --version
fluxctl user --help         # "unrecognized subcommand 'user'" means a release before 0.4.36
fluxctl agent --help        # "unrecognized subcommand 'agent'" means a release older than 0.4.8
```

## Upgrade, pin, roll back, uninstall

Full pages: [Upgrade](upgrade.md) and [Uninstall](uninstall.md). The short version:

```bash
# upgrade: run the installer again (idempotent; the old version is kept)
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash
# pin or roll back: --version X (a relink if X is already on disk)
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --version 0.4.36
# uninstall (VM images and state are kept)
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --uninstall
```

Back up first ([backup-daemon.md](backup-daemon.md)), and note that re-running the installer on Linux does not replace
the unit or the binary the service runs: see [upgrade.md](upgrade.md#linux-service).

## Run the daemon

Signing in to Studio, API tokens and reaching the daemon from another machine: [studio-access.md](studio-access.md).

The binaries are a CLI, a daemon and an MCP server in one (`fluxctl`). For a quick try you need no daemon: `fluxctl run`
starts a throwaway VM. For the API and for agents you want it running:

| Where | How |
|---|---|
| macOS | `fluxctl service install` (from your source build; keep the checkout where it is). It is a LaunchAgent (starts at login) and needs a logged-in session for snapshots. `fluxctl service status`, `fluxctl service uninstall`. Check: `curl -s http://127.0.0.1:7788/healthz` |
| Linux | `curl ... \| sudo bash -s -- --service` (systemd or OpenRC), or by hand: install the unit the package ships: `sudo install -m 0755 ~/.local/share/fluxvm/current/bin/fluxctl /usr/local/bin/`, `sudo install -m 0644 ~/.local/share/fluxvm/current/share/config.example.toml /etc/fluxvm.toml`, `sudo install -m 0644 ~/.local/share/fluxvm/current/share/systemd/fluxvm.service /etc/systemd/system/`, then `sudo systemctl daemon-reload && sudo systemctl enable --now fluxvm`. The daemon loads its eBPF objects from `/usr/lib/fluxvm/bpf` by default, and the installer does not put them there: `sudo mkdir -p /usr/lib/fluxvm && sudo cp -r ~/.local/share/fluxvm/current/lib/bpf /usr/lib/fluxvm/` ([linux-package.md](linux-package.md#installing)). Host preparation (QEMU, Cloud Hypervisor, a bridge): `scripts/bootstrap-host.sh` |

There is no Homebrew formula or `brew services` path any more (withdrawn after 0.4.21). `fluxctl doctor` can still print a
Homebrew restart hint on a Mac: a known issue in the CLI text, not fixed in these docs.

## Connect an agent

```bash
fluxctl mcp install claude-code --allow-write       # or: codex, gemini, cursor, vscode; --dry-run prints the change
fluxctl mcp status
```

For an agent you do not fully trust, do not hand it the admin credential: mint a scoped token for one session and give
the agent that (see [session tokens](agent-sessions-guide.md#4-letting-an-agent-use-a-session-safely)).

## Alternatives: source

**Homebrew and macOS tarballs** are not published. On a Mac, build from source (below) or use
[FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1).

**Linux:** releases ship tarballs only (`fluxvm-<version>-linux-<x86_64|aarch64>.tar.gz`, each with a `.sha256`); `.deb` and `.rpm`
packages are no longer built.

```bash
V=0.4.36; B=https://github.com/zyvorai/zyvor-fluxvm/releases/download/v$V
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
  truncated download, a broken mirror, and a swapped tarball, but not a compromised release.
- **Build provenance (Linux, optional).** The v0.4.36 tarballs have GitHub build attestations. With a signed-in
  [GitHub CLI](https://cli.github.com), on the downloaded file:

  ```bash
  gh attestation verify fluxvm-0.4.36-linux-x86_64.tar.gz -R zyvorai/zyvor-fluxvm    # exit status 0 means verified
  ```

  Checked 2026-12-25 for both Linux tarballs: built by `release-linux.yml` from tag `v0.4.36`. The installer does not run
  this check. For provenance on macOS see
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
| `unrecognized subcommand 'user'` (or `'token'`) | Published 0.4.35 does not have them. They need FluxVM 0.4.36 or newer: run the installer again with `--version 0.4.36`. |
| `/readyz` is `ok:false`: `missing BPF object ...` | [Copy the eBPF objects](#if-doctor-or-readyz-complains). |
| `doctor` red for QEMU or cloud-image-utils | [Install them](#if-doctor-or-readyz-complains). |
| `create --spec` as root: `Permission denied` on a file under `/home` | The AppArmor `fluxctl` profile: [move the spec to /var/lib/fluxvm](#apparmor). |
| A new VM cannot reach the internet, not even ping | The node default egress mode is `loopback`: [open it](#your-first-vm-and-the-egress-default). |
