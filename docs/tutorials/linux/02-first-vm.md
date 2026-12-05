# 02. Your first VM

**Goal:** an Ubuntu VM created from a JSON spec and reachable over SSH, with no root and no daemon.

## 1. A private workspace

By default FluxVM keeps state in `/var/lib/fluxvm`, which only root can write. Give the tutorial its own directory:

```bash
export T=$HOME/fluxvm-tutorial
mkdir -p $T/img $T/state $T/run
cat > $T/fluxvm.toml <<EOF
listen = "127.0.0.1:47788"
state_dir = "$T/state"
run_dir = "$T/run"
virtiofsd_binary = "/usr/libexec/virtiofsd"
EOF
export FLUXVM_CONFIG=$T/fluxvm.toml
export RUST_LOG=error      # optional: hides warnings that are expected without root
```

Repeat the three `export` lines in every new terminal. (`virtiofsd_binary` is used in chapter 04; the path is where
Ubuntu puts it.) Port 47788 stays out of the way of a system daemon on the default 7788.

```console
$ fluxctl config check
/home/you/fluxvm-tutorial/fluxvm.toml: 0 errors, 0 warnings, 0 notes
```

Without a daemon, `fluxctl` works directly on `state_dir`.

**Keep `state_dir` short: 48 characters at most.**

```bash
printf %s "$T/state" | wc -c
```

Each VM has a Unix socket at `state_dir/instances/<36-character id>/serial.sock`, and Linux limits socket paths to 107
characters. With a longer `state_dir`, QEMU exits at once with `UNIX socket path ... is too long` (see the VM's log),
while `create` and `start` still report `running`. If yours is too long, use a shorter directory for `T`.

## 2. An image and a key

```bash
curl -fLo $T/img/noble.img https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img
ssh-keygen -t ed25519 -N '' -f $T/id
```

**The download was not run while writing this**; a local copy of the Ubuntu 24.04 cloud image was used. FluxVM does not
write to the base image: each VM gets its own overlay disk.

## 3. The spec

```bash
cat > $T/vm.json <<EOF
{
  "name": "tut-web",
  "backend": "qemu",
  "image": "$T/img/noble.img",
  "vcpus": 2,
  "memory_mib": 1024,
  "disk_size_gib": 8,
  "network": {
    "mode": "user",
    "forwards": [
      {"host_port": 47722, "guest_port": 22, "protocol": "tcp", "host_addr": "127.0.0.1"}
    ]
  },
  "cloud_init": {
    "hostname": "tut-web",
    "user": "zyvor",
    "ssh_authorized_keys": ["$(cat $T/id.pub)"]
  }
}
EOF
```

- `network.mode = "user"` is QEMU's built-in NAT. It needs no privileges.
- The forward makes the guest's port 22 reachable at `127.0.0.1:47722`. **Always set `host_addr`.** Without it the
  forward listens on `0.0.0.0` and is reachable from other machines.
- `cloud_init` creates the login user on first boot.

Lint it before creating anything:

```console
$ fluxctl vm-spec check $T/vm.json
/home/you/fluxvm-tutorial/vm.json: 0 errors, 0 warnings, 0 notes
```

The checker catches typos, which the daemon would otherwise ignore. For a deliberately broken file:

```console
$ fluxctl vm-spec check bad.json
warning vcpu  unknown key, ignored by the daemon (did you mean `vcpus`?)
        fix: rename it to `vcpus`
warning image  /no/such.img does not exist on this machine
        fix: check the path, or run with --offline when the spec is for another host
info    network.forwards[0]  no host_addr: the forward listens on 0.0.0.0, reachable from outside the host
bad.json: 0 errors, 2 warnings, 1 note
```

## 4. Create

```bash
fluxctl create --spec $T/vm.json
```

It returned in under a second (trimmed):

```json
{
  "id": "8950977b-5905-4ad1-9826-a318c8f9ef7c",
  "name": "tut-web",
  "backend": "qemu",
  "status": "running",
  "pid": 2111901,
  "workspace": "/home/you/fluxvm-tutorial/state/instances/8950977b-...",
  "guest_ip": null
}
```

Without `RUST_LOG=error` you also see two warnings that are normal for this setup: network policy, rate limits and flow
records are **not enforced** on a user-NAT interface, and the VM's cgroup could not be created without root.

`running` means the QEMU process is up. The guest is still booting.

```console
$ fluxctl -o table list
ID                                    NAME     STATUS   BACKEND  IP
8950977b-5905-4ad1-9826-a318c8f9ef7c  tut-web  running  qemu     -
$ fluxctl wait tut-web --for running
{"id":"8950977b-...","reached":"running","status":"running"}
```

`guest_ip` stays empty with user networking; that is expected. `-o wide` adds vCPUs, memory, tenant, labels and creation
time. VM commands accept a name, a full id or a unique id prefix.

## 5. Log in

```bash
fluxctl ssh tut-web -- -i $T/id "cloud-init status --wait; hostname; uname -r"
```

```console
status: done
tut-web
6.8.0-147-generic
```

The first boot can take a few minutes on a slow disk. If SSH refuses the connection, wait and retry, or watch the boot
with `fluxctl logs tut-web --follow`.

## A throwaway VM: `fluxctl run`

`run` creates a VM, runs a command over SSH and deletes the VM:

```bash
fluxctl run $T/img/noble.img --memory-mib 768 -p 127.0.0.1:47731:22 -- uname -r
```

```console
creating tut-run from /home/you/fluxvm-tutorial/img/noble.img…
waiting for ssh on 127.0.0.1:47731…
Connection timed out during banner exchange
...
6.8.0-147-generic
deleting tut-run…
```

(The run shown also passed `--name tut-run`.) The repeated connection messages are normal while the guest boots.

> **On Linux you must pass `-p 127.0.0.1:<port>:22`.** Without it `run` prints `still waiting for the guest's address`
> until it gives up, because a user-NAT guest has no address of its own. Write the `127.0.0.1:` part: `run` only uses a
> loopback forward for SSH, and a `-p HOST:GUEST` without an address listens on all interfaces.

`--keep` retains the VM. See `fluxctl run --help` for `--cpus`, `--user` and `-v HOST:GUEST[:ro]`.

## What can go wrong

| You see | Cause and fix |
|---|---|
| `qemu-img: Use the --shrink option to perform a shrink operation` | `disk_size_gib` is smaller than the image's virtual size. Raise it, and delete the `failed` VM record that is left. |
| `Could not set up host forwarding rule` in the VM's log | the host port is taken. Pick another. Also see [chapter 03](03-lifecycle-and-labels.md#what-can-go-wrong). |
| the VM says `running` but its QEMU process is gone; the log says `UNIX socket path ... is too long` | shorten `state_dir` (section 1) and recreate |
| permission errors under `/var/lib/fluxvm` or `/run/fluxvm` | `FLUXVM_CONFIG` is not set in this terminal |
| `launching guestfs: I/O error: Permission denied` | the spec enables the guest agent, which needs root here. Remove `agent`; see [chapter 04](04-guest-access.md#the-guest-agent). |

Next: [lifecycle and labels](03-lifecycle-and-labels.md).
