<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# Running a workload on Linux: FluxVM container or microVM

On Linux you choose how an image runs, behind one front door:

```bash
fluxctl sandbox run alpine:3.22 --runtime container --trust dev -- echo hi   # FluxVM's own container runtime
fluxctl sandbox run alpine:3.22 --runtime vm        -- echo hi               # a microVM (see "One microVM per image")
fluxctl sandbox run alpine:3.22 --runtime auto --trust agent -- echo hi      # auto: the isolation follows the trust level
```

`container` is **FluxVM's own** runtime: no Docker, no runc, nothing to install besides FluxVM. It is shaped like systemd services and
systemd-nspawn, not like a Docker clone: every container is a transient systemd unit, and the profile is written in systemd's
hardening vocabulary. `vm` is a microVM with its own kernel. The default `auto` picks by trust and always says what it picked.

## One microVM per image

On x86_64 Linux an image can run in its own microVM (QEMU/KVM) with its own kernel. This is what `auto` picks for
`untrusted` and `agent` code, which is also the default trust.

```bash
sudo scripts/build-oci-boot.sh /tmp/oci-boot          # kernel + initramfs, built once
sudo install -D -t /var/lib/fluxvm/oci/boot /tmp/oci-boot/oci-*
sudo modprobe vhost_vsock
sudo fluxctl sandbox run alpine:3.22 --rm -- sh -c 'uname -r; exit 3'
```

The host needs `/dev/kvm`, `/dev/vhost-vsock`, `qemu-system-x86_64`, `qemu-img` and `mke2fs`; `fluxctl sandbox
runtimes` says which is missing. The image is pulled by FluxVM and unpacked **inside a throwaway VM** with no network
card, so the host does not parse the image's tar. The result is cached as ext4 per manifest digest; each sandbox gets a
qcow2 overlay on it. Init's configuration and the guest agent token are appended to the initramfs.

What it does: run the image's process as the image's user, `-e`, `-w`, `-u`, `--entrypoint`, read-only or writable root,
restart policy, exit code, console logs, `exec` and file access over vsock, TTL, delete, and an egress allow-list.

### Network: none, or an allow-list

The microVM has **no network card**, with or without an allow-list. By default it has no way out. `--allow-host`
(`allow_hosts` in the API) lets it reach the listed names over HTTP and HTTPS:

```bash
sudo fluxctl sandbox run python:3.12-alpine --allow-host pypi.org --allow-host '*.pythonhosted.org' -- pip download requests
```

Init listens on `127.0.0.1:3128` in the guest, sets `HTTP_PROXY`/`HTTPS_PROXY`, and carries each connection over vsock to
a host port that belongs to that VM. The daemon serves it with the same proxy and rules as a native container's
allow-list (ports 80 and 443, public addresses only, DNS resolved on the host). See
[egress-enforcement.md](egress-enforcement.md) for what gets past it.

This is not general guest networking: there is no interface, route or resolver, so a program that does not use an HTTP
proxy has no network, and there is no UDP, ICMP, other port or inbound connection. The listener lives in the process that
started the VM (the daemon, or `fluxctl sandbox run` while it follows the VM); without it the guest has no way out. A
daemon restart reattaches it on the next reaper tick. Boot artifacts built before this change do not know the VM's
port, so an allow-list reaches nothing until they are rebuilt.

What it does **not** do yet, and refuses: a network card, published ports, `expose`, private networks, volumes,
`secret_env`, health checks, create without start, arm64 hosts, emulating another architecture.
The kernel and initramfs are not published as release artifacts; you build them. QEMU runs with the same privileges as
for any other FluxVM VM: there is no extra jail around it.

**What is tested** (`.github/workflows/oci-microvm-linux.yml`, `scripts/test-oci-microvm-linux.sh`, on a GitHub runner
with KVM, `alpine:3.22`): the default for an untrusted image is a microVM; the process's exit code and console output;
a guest kernel release and boot id that differ from the host's; loopback as the only network interface; a read-only root,
and writes in a writable one not reaching the next sandbox; `exec` over vsock; the refusal of published ports. For the
network: nothing reachable without an allow-list; with one, a listed name over HTTP and `CONNECT`, and refusal of an
unlisted name, another port, a listed name that resolves to loopback, the metadata address, direct connections and DNS;
a second microVM dialling the first one's port and not being served; and under a daemon, stop/start, a daemon restart
and delete. It uses `example.com`, so it depends on the internet. Not tested: other proxy clients (`apk`, `pip`, `curl`),
TTL, restart policy, pause, snapshot restore, fork, migration, a rootless daemon, load, and any attempt to escape the
guest.

## What already existed (read before this change)

| Piece | What it is | Linux host runtime? |
|---|---|---|
| [oci-sandboxes.md](oci-sandboxes.md), `fluxvm-oci-init`, `oci_sandbox.rs` | one microVM per container image: `vz` (macOS), and QEMU on x86_64 Linux (above) | yes, without a network card |
| `docker.sock` subset ([docker-engine.md](docker-engine.md)) | Docker Engine API subset, each container a microVM (macOS); `fluxctl docker` = a real `dockerd` in one managed VM | no: both run in VMs |
| `fluxvm-container-agent` / `-client` / `-protocol` / `-containerd-shim` | in-guest OCI supervisor (pivot_root, namespaces, cgroup v2, seccomp, capabilities) for containerd/Kubernetes Pod VMs. It runs **inside a guest**, over vsock | no: guest side only, not a host runtime |
| `fluxvm-procbox`, `procbox_sandbox.rs` ([procbox.md](procbox.md)) | rootless Landlock + seccomp **process** sandbox on the host kernel: no image, no rootfs, no cgroups | partly: a process tier, not a container |
| QEMU, Cloud Hypervisor, Firecracker, the in-tree KVM engine, the jailer, `fluxvm-cgroup`, `spec_lint` | microVM backends on Linux; per-VM cgroup v2 | yes, for **VM sandboxes** (a Debian image), not for OCI images |
| `fluxvm-image` `Puller`/`BlobStore`, `fluxvm-oci-init` `unpack` | native registry pull and layer unpacking (diff_id check, whiteouts, symlink-safe) | reused here |

Before the native container runtime and the image microVM, Linux had no way to run an OCI image.

## The decision

- **Both runtimes, one front door** (`runtime` on the sandbox API, `--runtime` in `fluxctl`, `sandbox.container.default_runtime` in config).
- **`container` is FluxVM's own native runtime**: `fluxvm-ctr` (this change). Pull and unpack reuse the existing image code; the launcher
  `fluxvm-container-run` does namespaces, cgroup v2 (through systemd), seccomp and capability drop. It is built on the pieces already
  in the repo (procbox's seccomp compiler, oci-init's unpacker), not on Docker or runc.
- **systemd runs the container**, as in nspawn: lifecycle, restart policy, cgroup delegation and limits, ordering and the lifetime come from
  a transient unit, not from FluxVM re-implementing a supervisor. Without systemd as PID 1 the same runtime runs with the daemon managing
  the cgroup directly.
- **Safe by default**: `auto` gives `dev`/`trusted` workloads a container and `untrusted`/`agent` workloads a microVM; `container` for
  untrusted code is **refused** unless the operator allows it **and** the caller asks for it. `auto` never falls from `vm` back to `container`.
- **Not Docker API compatible, by design.** Docker API clients keep using the `docker.sock` subset or `fluxctl docker` (see the matrix).

## Support matrix

| | `container` (native, this change) | `vm`, one microVM per container | shared-VM engine (`fluxctl docker`) |
|---|---|---|---|
| Linux host | yes (needs the host checks below) | yes on x86_64, without a network card; VM sandboxes without an image work | yes (a real `dockerd` in one VM) |
| Isolation | shares the host kernel: namespaces, cgroup v2, seccomp, dropped caps. A kernel bug reachable through an allowed syscall is an escape | own kernel behind KVM; an escape needs a hypervisor bug | containers share the engine VM's kernel; the VM is the boundary to the host |
| Start time | tens of ms to start the process once the image is unpacked (first use pays pull + unpack) | about a second on vz; seconds for a cold Linux VM boot (snapshot restore is the fast path, see below) | one VM start (minutes the first time, it installs Docker), then container-fast |
| Docker API | no | the `docker.sock` subset (macOS) | full |
| Rootless | yes, with an unprivileged user namespace (uid 0 inside = your uid; see AppArmor note) | needs `/dev/kvm` access, no root | engine VM needs `/dev/kvm` |
| Kernel features | cgroup v2, seccomp, mount/pid/ipc/uts/net namespaces; user namespaces for rootless; systemd >= 240 for `append:` logs | `/dev/kvm` (KVM), a backend (QEMU/Cloud Hypervisor/Firecracker) | `/dev/kvm` |
| Limits | memory, cpu, pids, io weight (cgroup v2 via systemd or direct) | vcpus, memory | engine VM |
| Network | none (loopback) by default, or the host namespace for trusted code. Published ports (`-p`, TCP and UDP, root daemon) through the daemon, an egress allow-list with `--allow-host` ([egress-enforcement.md](egress-enforcement.md), root daemon) | NIC with the egress policy (vz); on Linux no network card, an optional egress allow-list (`--allow-host`) | docker networks |
| exec / files / logs / TTL / delete | yes (same sandbox API) | yes | docker CLI |

### Which one should I pick

- Your own build and test loops, CI steps, dev tools: `container` (fast, rootless, systemd-managed).
- Code you did not write, anything an agent chooses to run, multi-tenant: `vm`.
- You need `docker build`, Compose, networks, the Docker API: `fluxctl docker`.

## One front door

```bash
fluxctl sandbox run IMAGE [--runtime auto|container|vm] [--trust dev|trusted|untrusted|agent]
                    [--allow-container-untrusted] [--memory-mib N] [--cpu-percent N] [--pids N] [--io-weight N]
                    [--net none|host] [--writable-root] [--restart on-failure] [--print-unit] [-- CMD...]
fluxctl sandbox inspect ID [--unit]     # the runtime decision, the container as a systemd unit, its state
fluxctl sandbox runtimes                # what this host supports, with fix hints (also in `fluxctl doctor`)
fluxctl sandbox logs ID                 # console tail and the exit code
```

The same fields exist on `POST /v1/sandboxes` (`runtime`, `trust`, `allow_container_untrusted`, `container`), on the MCP
`sandbox_create` tool, and as defaults in config:

```toml
[sandbox.container]
default_runtime = "auto"       # auto | container | vm
default_trust = "untrusted"    # a request that does not say gets the safe default
allow_untrusted = false        # lets callers pass allow_container_untrusted
mount_roots = []               # host directories a container may bind-mount from; empty = no bind mounts
```

`auto` explains itself in every output (stderr of `sandbox run`, the labels `fluxvm.runtime` and `fluxvm.runtime.reason` on the record):

```
runtime: container (auto: trust=dev gets a native container (fast start, shares the host kernel))
container: the workload shares the host kernel. Namespaces, cgroup v2, seccomp and dropped capabilities confine it, ...
```

Refusal for untrusted code (HTTP 403 on the API):

```
refusing runtime=container for untrusted code. container: the workload shares the host kernel... vm: the workload runs in its
own kernel behind hardware virtualization... Use --runtime vm, or have the operator set sandbox.container.allow_untrusted = true
and then pass --allow-container-untrusted
```

### `--print-unit`: the container is transparent

`fluxctl sandbox run alpine --runtime container --trust dev --memory-mib 256 --print-unit` runs nothing and prints the unit the daemon would
start, plus the equivalent `systemd-run` command. `fluxctl sandbox inspect ID --unit` prints the real one. Example:

```ini
[Unit]
Description=FluxVM container fx-1a2b3c4d (alpine:3.22)

[Service]
Type=exec
Delegate=yes
MemoryMax=256M
MemorySwapMax=0
TasksMax=512
Restart=no
KillMode=control-group
NoNewPrivileges=yes
StandardOutput=append:/var/lib/fluxvm/instances/<id>/console.log
ExecStart=/usr/bin/fluxvm-container-run run --spec /var/lib/fluxvm/instances/<id>/spec.json

# Enforced by fluxvm-container-run inside the container, in systemd's own vocabulary.
[X-FluxVM-Container]
RootDirectory=...   ReadOnlyPaths=/   PrivateTmp=yes   PrivateDevices=yes   PrivateNetwork=yes   PrivateUsers=yes
CapabilityBoundingSet=CAP_CHOWN CAP_DAC_OVERRIDE ...   SystemCallFilter=~ptrace mount umount2 pivot_root ... unshare setns
```

The `[Service]` section is real systemd configuration (cgroup delegation and limits, restart, lifetime, logs, `NoNewPrivileges`).
The `[X-FluxVM-Container]` section uses the same directive names for what the launcher enforces inside the container; systemd ignores
`X-` sections, so the file loads as is, and a hardening directive can be lifted from it into your own units. (`RootDirectory=` and
`PrivateUsers=` cannot be given to systemd directly: it would need its own pivot into a rootfs it did not prepare, and the user manager
refuses it, see "Verified".)

## How the native container runs

1. `oci_images::pull` fetches the image (existing registry code, per-digest blob store). `ensure_cache` unpacks the layers once per
   manifest digest into `ctr/rootfs/<digest>-<user|root>` (diff_ids verified, whiteouts honoured, no path escapes), with the mountpoints
   a read-only root needs. Read-only root (the default) shares that directory between containers; `--writable-root` takes a private copy
   (`cp --reflink=auto`: a reflink on btrfs/XFS, a plain copy elsewhere).
2. The spec (`spec.json`) is derived by one pure function (`build_spec`): image process rules (Entrypoint/Cmd, env, workdir, user) as in
   the vz path, limits against the operator caps, refusals for what is not implemented.
3. systemd starts `fluxvm-container-run run` as a transient unit (`systemd-run`, `--user` when the daemon is not root). The launcher
   unshares mount, pid, ipc, uts and net (and user when unprivileged), bind-mounts the rootfs (read-only on request), mounts `/proc`,
   a minimal `/dev` (`null zero full random urandom tty`), `/tmp`, `/run`, `pivot_root`s, drops capabilities from the bounding set,
   sets `no_new_privs`, installs the seccomp filter (the procbox denylist plus `unshare`/`setns`; shown in the unit as
   `SystemCallFilter=`), and `exec`s the entrypoint as PID 1.
4. `exec` joins the container's cgroup and namespaces (`setns`) and runs the command with the same restrictions; `fs read/write` join
   the mount namespace and do the file I/O there, so symlinks resolve inside the container. `logs` read the console file and the exit
   code. `delete` stops the unit, removes the cgroup and the workspace. TTL becomes `RuntimeMaxSec=` and the sandbox TTL reaper.
5. Limits are never silently dropped: a limit that cannot be enforced fails the start.

### Cgroup delegation and the "failed to delegate cgroup controllers" warning

The daemon used to warn when it was not given a delegated subtree. `packaging/systemd/fluxvm.service` now sets `Delegate=yes`, the
warning explains the fix, and `fluxctl doctor` reports which controllers are available. Containers do not depend on the daemon's
delegation: each is its own unit with `Delegate=yes`.

### Without systemd as PID 1 (Alpine/OpenRC, containers, WSL)

The same runtime, with `manager = "direct"` (chosen automatically): the daemon starts the launcher itself (new process group, console
file as stdout), the launcher creates `<daemon cgroup>/fx-XXXX`, writes the cgroup v2 files (`memory.max`, `memory.swap.max`,
`memory.oom.group`, `cpu.max`, `pids.max`, `io.weight`), and moves itself in. Restart policy and `RuntimeMaxSec` come from the daemon's
TTL instead of systemd. `fluxctl doctor` reports this as `manager: no systemd manager available`.

### Rootless, and the AppArmor catch on Ubuntu

Rootless containers map your uid to root inside a user namespace (`PrivateUsers=yes`); other uids need a root daemon (or `newuidmap`,
not implemented). **Ubuntu 23.10 and later restrict unprivileged user namespaces with AppArmor**
(`kernel.apparmor_restrict_unprivileged_userns=1`): a program without an AppArmor profile that says `userns,` gets a namespace without
capabilities, and the launcher cannot mount or pivot. Fix, either:

- install `deploy/apparmor/fluxvm-container-run` (`sudo cp` into `/etc/apparmor.d/`, `apparmor_parser -r`), the way Ubuntu does for runc,
  crun and podman; or
- run the daemon as root (rootful containers need no user namespace); or
- `sysctl kernel.apparmor_restrict_unprivileged_userns=0` (a system-wide relaxation, not recommended).

`fluxctl doctor` and `fluxctl sandbox runtimes` detect this and print the fix. The launcher itself refuses with the same hint instead of
failing obscurely.

## Bind mounts

```bash
fluxctl sandbox run --runtime container --trust dev \
  --mount /srv/app/data:/data --mount /srv/app/app.conf:/etc/app.conf:ro  alpine:3.22 sh -c 'cat /etc/app.conf; ls /data'
```

`--mount SRC:DST[:ro]` (repeatable; in the API `container.mounts: [{source, target, read_only}]`) binds a host directory or regular
file into the container, like `docker run -v` or nspawn's `--bind`/`--bind-ro`; `fluxctl sandbox run --print-unit` shows them as
`BindPaths=` / `BindReadOnlyPaths=`. Because a bind mount hands the container part of the host, it is **off until the operator names
the directories it may come from** (`sandbox.container.mount_roots`), and then:

- the source must exist and, after symlinks are resolved, sit under one of those directories (a link that leads out is refused). A
  source that contains or lies inside the daemon's `state_dir` or `run_dir` is refused even under an allowed root: that is where the API
  keys and other containers' files are. Keep the roots out of reach of untrusted users (a directory they can swap for a link is not safe);
- only an operator token may ask: a tenant-scoped token is refused;
- only `dev` and `trusted` code (not `untrusted`/`agent`), and only a native container: a request that resolves to a microVM with mounts
  is refused rather than started without them;
- the target is an absolute path without `.`/`..`, not `/` and not under `/proc`, `/sys`, `/dev`; at most 16 per container.

What the container sees keeps the host's owner and mode, and a native container runs as `nobody` unless the image or `--user` says
otherwise, so a directory the container user cannot write stays unwritable (`--user 0`, or a directory it may write). The container
gets its own copy of the image's root (the shared cache cannot grow mountpoints); the launcher makes a missing mountpoint, walking the
target one component at a time and refusing a symbolic link anywhere in it, then binds from a descriptor opened on the source, so
nothing inside the image can redirect a mount. `read_only` is a read-only bind (and stays so for a sub-mount); the image root stays
read-only as usual. Mounts nest (parents first). Not here yet: `tmpfs`, mount propagation options, and
named volumes through the Docker shim (it still refuses `-v` and says so).

## Named volumes

```bash
fluxctl sandbox run --runtime container --trust dev -v data:/data alpine:3.22 sh -c 'date >>/data/log; cat /data/log'
```

`-v NAME:/path[:ro]` (`volumes` in the API, at most 4) binds `<sandbox.volumes_dir>/<tenant>/<name>` (default
`<state_dir>/volumes`) into the container. The directory is made on first use, survives the container, belongs to one
sandbox at a time (until it is deleted), and needs no `mount_roots`. A root daemon gives an empty new volume to the
container's user, and keeps the default volumes directory closed to other host users.

## Exit status, restarts and health checks

A container that exits for good is recorded as `stopped`, with its code in the `fluxvm.runtime.exit_code` label.

- A plain `restart = on-failure|always` under systemd is systemd's `Restart=` (with its start rate limit).
- `max_restarts`, `healthcheck`, and any restart policy without systemd are the daemon's: the unit runs once and the daemon
  starts it again after 1 s, doubling to 60 s. `max_restarts` counts from the last `start` somebody asked for.
- `healthcheck` runs its command inside the container, as `exec` does, every `interval_seconds`; `sandbox logs` reports
  `health` and `restarts`. After `retries` failures the container is `unhealthy`, and is restarted when the restart policy
  and the cap allow it, otherwise left running.
- These need a running daemon. While it is down nothing is restarted or checked; it picks up again when it starts.
  Without a daemon, `fluxctl sandbox run` does both while it follows the container.

## Published ports

```bash
fluxctl sandbox run --runtime container --trust dev -p 8080:80 -p 127.0.0.1:5353:53/udp  nginx:alpine
```

`-p [HOSTIP:]HOST:CONTAINER[/udp]` (repeatable, at most 32; `container.net = none` containers only; the same as `ports` on
`POST /v1/sandboxes` and `-p` on the Docker surfaces). The **daemon** listens on `HOSTIP:HOST` in the host's network namespace
(`127.0.0.1` when no address is given; `0.0.0.0` or another address only if you say so) and, for each TCP connection or UDP client,
creates a socket **inside the container's network namespace** and connects it to `127.0.0.1:CONTAINER` there, then copies bytes both
ways. The container is not given an interface, an address or a route, and nothing on the host's network changes (no veth, bridge, NAT
or firewall rule, so it coexists with Cilium, kube-proxy, libvirt and ufw). What follows from that:

- Needs a **root daemon** (it enters the container's namespace). A rootless daemon refuses a published port with that reason.
- The app inside sees every client as `127.0.0.1`; a service bound to `127.0.0.1` inside is reachable through the port (Docker would
  not reach it). Throughput is a userspace copy, up to 256 concurrent connections per TCP port and 1024 client flows per UDP port; a
  UDP flow expires after 60 s without a datagram.
- The ports belong to the daemon, not to the container: they open before the container is launched (a port that is taken fails the
  create or start and names the port), close on stop and delete, are reopened after a daemon restart for every running container, and
  are released 10 s after a container goes down (a restart policy brings it back in time). `fluxctl sandbox run` against no daemon serves
  them only while that command runs.
- `container.net = host` and `-p` are refused together on the sandbox API (the container is already on the host's addresses); the Docker
  surface drops `-p` there, as Docker does. `fluxctl sandbox inspect` lists the published ports.

## What is not there yet (refused, never faked)

- **A network card for the image microVM on Linux** (only the HTTP/HTTPS allow-list above exists), arm64 Linux hosts, published boot artifacts, and faster starts (the image
  microVM cold boots every time). `runtime: vm` without an image creates the usual VM sandbox.
- **Private networks, secrets** for containers: refused with a reason (host bind mounts, named volumes, published ports and the egress
  allow-list exist). `--offline` (the default) is a network namespace with only loopback. The egress allow-list
  ([egress-enforcement.md](egress-enforcement.md)) and published ports (below) need no container network; an allow-list on a rootless
  daemon is refused. Networking plan: veth + bridge only when the daemon is root and configured; rootless user-mode networking
  (slirp4netns style; `fluxvm-usernet` is the likely base) otherwise; the egress policy then applies at the bridge.
- Non-root image users under a rootless daemon; user *names* are resolved from the image's `/etc/passwd` for a root daemon.
- Stacks (`after`/`requires` exist on the spec and in the unit; the stack file format does not drive them yet).
- Overlay rootfs (copy or shared read-only today; overlayfs is available on the test host).

## Next tier: faster starts (design only, not in the first slice)

The rootfs layer is a function `image -> directory` (`ensure_cache`) and the runtime only needs a rootfs path, so these slot in without
changing the runtime API (`spec.rootfs` stays a directory or, later, a mount the launcher is given).

- **Lazy pulling.** A FAST '26 paper (https://www.usenix.org/system/files/fast26-wang-li.pdf) is reported to find that image pull is about 76% of
  container start time while only about 6.4% of that data is read. *Not verified here: I could fetch the PDF but not read its text.*
  Candidates: **Nydus** (on-demand chunk download; can serve through in-kernel EROFS), **SOCI** (keeps the original OCI image and adds a
  separate index artifact in the registry, so existing images work).
- **EROFS layers.** containerd 2.3.0 (30 April 2026) release notes list "Add EROFS layer media type", "Support zstd-wrapped EROFS layers",
  "Add os.features support for EROFS native container images" and "Add dmverity support to the erofs snapshotter" (verified against the
  release page; the claim that layers are received straight from a registry is implied by the media type, not stated, and I did not test
  it). No composefs-with-containerd-2.x source was found.
- **Pre-baked, snapshot-restored microVMs** are the fast path for `vm`: FluxVM already has snapshots and vm-templates; restore replaces
  cold boot (about two seconds against about eight on a Mac with the warm pool).
- **Needs real hardware or kernels to verify.** The test host's kernel is 7.0.0-43 (Ubuntu): `CONFIG_EROFS_FS=m` with zstd, lzma, xattr and
  file-backed mounts, `CONFIG_FS_VERITY=y`, overlayfs built as a module and loaded. The erofs module exists but is **not loaded**, and loading it
  or mounting needs root, so nothing EROFS was exercised. EROFS on-demand (fscache) support, dm-verity, and the lazy-pull candidates are
  untested here.

## Verification status

What ran for real, and what is only unit-tested. Nothing here was run on a Mac.

**Run live, in a Debian 13 guest** (own QEMU/KVM VM on the Linux test host, kernel 6.12.117, cgroup v2, systemd, statically linked
launcher, a static busybox as the image rootfs), both as an unprivileged user (rootless) and as root:

- `run`: PID 1 inside, own hostname, uid 0, exit code propagated (7) and recorded; read-only root (`Read-only file system`), tmpfs `/tmp`;
  `NoNewPrivs: 1`, `Seccomp: 2`, bounding set `a80425fb` (the Docker default set); `mount(2)` refused; only `lo` in the network namespace.
- `exec` (joins namespaces and cgroup; pid 2 inside, same restrictions), `fs write`/`fs read` through the mount namespace (mode kept),
  a write to the read-only root refused.
- cgroup v2 limits through the direct manager: `memory.max`, `memory.swap.max`, `pids.max`, `cpu.max` written and the container in the
  cgroup; an 80 MB allocation under `memory.max` 32 MiB was OOM-killed (`oom_kill` counted; `memory.oom.group` makes the kill take the whole
  container, a deliberate choice).
- A transient system unit (`systemd-run --property=Delegate=yes MemoryMax=48M TasksMax=24 ...`) running the launcher: the properties applied,
  exec worked inside the unit's cgroup, `systemctl stop` ended it.
- Two bugs found and fixed by this (the child shared the launcher's mount namespace; `/proc` changed under `setns`).

**Run live, on the Ubuntu 26.04 test host** (kernel 7.0, systemd 259 with a user manager, AppArmor restricting user namespaces):

- `systemd-run --user` with `Delegate=yes`, `MemoryMax`, `TasksMax`, `NoNewPrivileges`, `StandardOutput=append:` works; writing the cgroup v2 limit files in
  the delegated user subtree works (`memory.max=67108864`, `pids.max=32`, `cpu.max=50000 100000`).
- A rootless container **cannot start there**: `unshare -Ur` and the launcher fail at `setgroups`/`uid_map` (AppArmor `unprivileged_userns`
  denies capabilities), `RootDirectory=` is refused by the user manager (`EOPNOTSUPP`), `PrivatePIDs=yes` fails (`226/NAMESPACE`). The
  launcher reports the AppArmor cause and the fix. The shipped AppArmor profile was **not** installed or tested there (it needs root and
  changes system policy).
- `fluxctl sandbox run ... --print-unit` printed the unit and the `systemd-run` command for the host's user manager; `fluxctl doctor --host-only` printed the
  Linux runtime checks (manager, cgroup delegation `writable: false`, rootless `FAIL` with the AppArmor fix, seccomp, launcher, each runtime).
- Runtime choice through the real CLI against a local manager: `--runtime container --trust untrusted` refused with the isolation difference;
  `auto` with the default trust and `--runtime vm` for an image refused with the reason; `--trust dev` refused with the AppArmor cause.
- A real registry pull of `alpine:3.22`, layer unpack with diff_id verification into the shared rootfs (mountpoints added), the second call
  reusing the cache, the writable copy, and the image process resolved (`/bin/sh`): the ignored test `live_pull_and_unpack`.

**Unit-tested only** (golden strings and fakes): runtime selection and refusal rules, spec generation, unit/`systemd-run`/cgroup file
rendering, host verdicts and doctor lines, user resolution, the request/CLI/REST fields, `--print-unit`.

**Not verified at all:** the daemon end to end (create through the REST API, pull, start, exec, delete) with a real image; the systemd
**user** manager running the launcher (blocked by AppArmor on the only host with one); restart policy, TTL (`RuntimeMaxSec`), journald;
the direct manager as a non-root user; reflink copies; anything on macOS; EROFS, lazy pulling, snapshot-restored microVMs.
