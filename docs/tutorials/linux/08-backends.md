# 08. Backends

**Goal:** know which virtual machine monitor to choose and what each one needs.

| `backend` | Boots from | Extra requirements |
|---|---|---|
| `qemu` | a disk image (own firmware) | `qemu-system-*` |
| `cloud-hypervisor` | kernel or firmware plus disk | `cloud-hypervisor` binary |
| `firecracker` | kernel plus raw/ext4 root filesystem | `firecracker` binary; `jailer` for production |
| `flux-vm` | kernel plus root filesystem | `fluxvm-hypervisor`, and a kernel |
| `auto` | | picks one of the first three at create time |

**Only `qemu` booted a VM while writing this.** The test host had no `cloud-hypervisor`, `firecracker` or `jailer`
binary and no guest kernel readable without root. The other sections were checked against the example specs, `vm-spec
check` and the source. Everything in them that creates a VM is **not run while writing this**.

Neither `apt` nor `dnf` packages Cloud Hypervisor or Firecracker; `scripts/bootstrap-host.sh` (root) installs upstream
releases, or set `cloud_hypervisor_binary` and `firecracker_binary` in the config.

## auto

`"backend": "auto"` resolves once, at create:

1. Firecracker if the request has a `kernel`, or `firecracker_kernel` is set in the config;
2. otherwise Cloud Hypervisor if the request has a `kernel` or `firmware`, or `cloud_hypervisor_firmware` is set;
3. otherwise QEMU.

`flux-vm` is never chosen automatically. If the chosen binary is missing, create fails; this is what asking for
Firecracker on a host without it looks like:

```console
$ fluxctl create --spec fc.json
Error: spawning firecracker
Caused by:
    No such file or directory (os error 2)
```

## Cloud Hypervisor

[`examples/cloud-hypervisor.json`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/cloud-hypervisor.json):

```json
{
  "name": "ch-ephemeral",
  "backend": "cloud-hypervisor",
  "image": "/var/lib/fluxvm/images/ubuntu.qcow2",
  "vcpus": 2,
  "memory_mib": 2048,
  "kernel": "/usr/share/cloud-hypervisor/hypervisor-fw",
  "network": {"mode": "tap", "bridge": "vmbr0"},
  "cloud_init": {"hostname": "ch-ephemeral", "user": "zyvor", "ssh_authorized_keys": ["ssh-ed25519 REPLACE_ME"]},
  "ttl_seconds": 900
}
```

`tap` networking needs root and a bridge ([chapter 09](09-networking-and-policy.md)). The Ubuntu cloud images do not
boot with `hypervisor-fw`: for those give `kernel` and `initrd`, or use `qemu`.

## Firecracker

[`examples/firecracker.json`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/firecracker.json):

```json
{
  "name": "fc-ephemeral",
  "backend": "firecracker",
  "image": "/var/lib/fluxvm/images/ubuntu.ext4",
  "kernel": "/var/lib/fluxvm/kernels/vmlinux",
  "vcpus": 2,
  "memory_mib": 1024,
  "network": {"mode": "tap", "bridge": "vmbr0", "mac": "06:00:AC:10:00:02"},
  "ttl_seconds": 300
}
```

You can check a spec for another machine without its files:

```console
$ fluxctl vm-spec check --offline examples/firecracker.json
examples/firecracker.json: 0 errors, 0 warnings, 0 notes
```

### The jailer

The jailer runs each Firecracker process in a chroot as an unprivileged user. Use it for anything untrusted. It is one
setting for the whole host:

```toml
firecracker_binary = "/usr/local/bin/firecracker"   # must be an absolute path with the jailer

[jailer]
enabled = true
enforce = true                    # refuse to run Firecracker without the jailer
jailer_binary = "jailer"
uid = 123                         # not root
gid = 100
chroot_base_dir = "/srv/jailer"   # put it on the same filesystem as state_dir
```

`fluxctl config check <file>` tells you about missing paths and misspelled keys. For a file with a typo and no
`/srv/jailer`:

```console
warning jailer.chroot_base_dir  /srv/jailer does not exist
        fix: create it
warning listn  unknown key, ignored by the daemon (did you mean `listen`?)
        fix: rename it to `listen`
```

Starting jailed VMs needs root (**not run while writing this**). More:
[Firecracker jailer](../../operations.md#firecracker-jailer-chroot-uidgid-isolation-cgroups) and
[configs/production-hardening.toml](https://github.com/zyvorai/zyvor-fluxvm/blob/main/configs/production-hardening.toml).

> **Before upgrading a host that runs jailed Firecracker** (0.4.26-rc.2 release notes):
> - Restarting a stopped jailed VM could **truncate its root disk to 0 bytes**, and could do the same to a linked kernel
>   or cloud-init seed. If that happened, restore from a snapshot or backup and check the kernel.
> - A jailed VM could **take ownership of a shared kernel file**. Run `chown root:root` on it and verify its contents.
> - With `chroot_base_dir` on a **different filesystem** from `state_dir`, backups and clones contained nothing the
>   guest wrote. Take new ones.

## flux-vm

FluxVM's own engine, aimed at agent sandboxes, forking and fast restore. The example
[`examples/fluxvm-native-kvm.json`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/fluxvm-native-kvm.json):

```json
{
  "name": "native-kvm-linux",
  "backend": "flux-vm",
  "image": "/var/lib/fluxvm/images/linux-rootfs.raw",
  "kernel": "/var/lib/fluxvm/kernels/vmlinux",
  "vcpus": 1,
  "memory_mib": 512,
  "network": { "mode": "none" },
  "ttl_seconds": 3600,
  "agent": { "enabled": false }
}
```

For the in-tree KVM engine set, at the top level of the config:

```toml
fluxvm_engine = "kvm"
fluxvm_kernel = "/var/lib/fluxvm/kernels/vmlinux"
```

With `network.mode = "none"` the guest has no network device; `vm-spec check` notes that. Read
[native KVM without QEMU](../../native-kvm-no-qemu.md) for what the engine supports, and note the `flux-vm` snapshot
warning in [chapter 07](07-snapshots-backup-clone.md#if-you-use-the-flux-vm-backend-or-jailed-firecracker).

`fluxctl status` lists the hypervisors it thinks are available. Do not rely on it for `flux-vm`; check that the binary and
kernel exist.

## What can go wrong

| You see | Fix |
|---|---|
| `spawning firecracker: No such file or directory` | install it or set `firecracker_binary` |
| Firecracker or Cloud Hypervisor VM fails with a qcow2 or boot error | check the image format and the `kernel` the backend expects |
| `serve` refuses to start | `jailer.enforce` is on (or `auth.require` with a non-loopback `listen`) and `jailer.enabled` is not |

Next: [networking and policy](09-networking-and-policy.md).
