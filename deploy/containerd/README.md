# FluxVM containerd runtime v2 (Secure Containers)

Runs a Kubernetes Pod inside its own microVM through containerd.

| | |
|---|---|
| Runtime id | `io.containerd.fluxvm.v2` |
| Shim binary | `containerd-shim-fluxvm-v2` |
| RuntimeClass handler | `fluxvm` |

**Status: GA**, not a Kata-equivalence claim: do not advertise this RuntimeClass as full Kata-compatible. Validate VSOCK
stdio/TTY, CNI and PVC behaviour on your own KVM/containerd/Kubernetes node image before production.
Overview: [docs/secure-containers.md](../../docs/secure-containers.md).

## Install

Start with the [15-minute lab](../../docs/secure-containers-15min-lab.md), then the
[RuntimeClass flip runbook](../../docs/secure-containers-flip-runtimeclass.md) and the
[supported profile](../../docs/secure-containers-supported-profile.md).

1. Install the host binaries with `scripts/install-secure-containers.sh` or `scripts/provision-secure-containers-lab.sh`.
2. Merge `fluxvm-runtime.toml` into your containerd config (it is a fragment, not a complete config) and restart containerd.
3. Set shim environment variables as needed; examples are in [`env.example`](env.example).

After rebuilding the shim, stop leaked shim processes before retesting: `pkill -f containerd-shim-fluxvm-v2`.

**containerd 2.3+ / k3s 1.36+:** the stock `containerd-shim` 0.11 crate cannot parse containerd's `BootstrapParams`
(`IncorrectTag(46)`). FluxVM vendors a [patched copy](../../vendor/containerd-shim/README.fluxvm.md), derives
`TTRPC_ADDRESS` from `-address` when unset, and disables the shim's SIGCHLD reaper so CNI helper processes are not stolen.

## VMM backends

| `FLUXVM_CONTAINER_BACKEND` | Shares | Notes |
|---|---|---|
| `qemu` (default) | virtiofs | warm pool and hostPath broker hotplug |
| `cloud-hypervisor` / `ch` | virtiofs | needs CNI/tap (no user NAT) |
| `firecracker` / `fc` | ext4 packed at launch | set `FLUXVM_CONTAINER_KERNEL` (or the daemon's `firecracker_kernel`); no warm-pool share hotplug |

## Networking

- **CNI L2** is on by default. When the CRI sandbox has a Pod network namespace, the guest gets the real CNI Pod IP, MAC
  and routes. Plain `ctr` has no namespace and gets user-mode networking. Disable with `FLUXVM_CONTAINER_CNI=0`.
- IPv4/IPv6 dual-stack is replayed for the primary interface. Extra routable interfaces are refused;
  `FLUXVM_CONTAINER_CNI_STRICT_MULTI_INTERFACE=0` is for controlled labs only.
- On Cilium, `FLUXVM_CONTAINER_CNI_PROVIDER=auto` (default) or `cilium`; Multus `netN` interfaces are ignored for the primary
  handoff. See [cilium-cni.md](../../docs/cilium-cni.md) and [`deploy/k8s/cilium`](../k8s/cilium/README.md).
- `FLUXVM_CONTAINER_CNI_DATAPATH=auto` (default) replaces the bridge chain with a bridge-less eBPF redirect when the
  daemon's dataplane is `ebpf` or `cilium` and the Pod is a veth Pod without Multus secondaries; otherwise it uses the bridge
  and logs why. `bridge` forces the bridge; `direct` refuses to start the Pod rather than fall back.
  [direct-datapath.md](../../docs/direct-datapath.md)

## Processes, stdio and events

- containerd task lifecycle events are published, with asynchronous exit watching.
- Lifecycle RPC uses VSOCK port **17778**; authenticated stdin/stdout/stderr streams use **17779**. Terminal containers and
  execs get a real guest PTY. `FLUXVM_CONTAINER_STREAMING_STDIO=0` is only for debugging legacy non-TTY file stdio.
- Guest cgroup v2 stats and resource updates go through the container agent.
- Details: [Set 3](../../docs/secure-containers-set3.md), [Set 5](../../docs/secure-containers-set5.md).

## Volumes and devices

- Pod volumes under the sandbox UID (PVC, CSI, emptyDir, subpaths) are exported write-through into the guest.
- Other hostPaths are refused unless listed in `FLUXVM_HOSTPATH_ALLOW` (colon-separated roots);
  `FLUXVM_HOSTPATH_BROKER=1` adds QEMU/CH hotplug. Firecracker packs allowed roots at launch. [Set 4](../../docs/secure-containers-set4.md)
- Raw block and VFIO devices are reference-counted per container and hot-unplugged after the last owner is deleted; a
  failed unplug stays journaled for retry.
- VFIO requires the whole IOMMU group (`FLUXVM_CONTAINER_VFIO_REQUIRE_IOMMU_GROUP=1`, default), every member listed in
  `FLUXVM_CONTAINER_VFIO_ALLOW` and bound to `vfio-pci`. `FLUXVM_CONTAINER_GUEST_DEVICE_ALLOW` adds exact guest character
  nodes; `FLUXVM_CONTAINER_DEVICE_UNPLUG_TIMEOUT_SECS` bounds the unplug wait.
- Tools: `scripts/inspect-secure-container-devices.sh`, `scripts/e2e-secure-containers-device-lifecycle.sh` (use a disposable raw-block PVC).

## Guest security

- OCI hardening in the guest: supplementary GIDs, umask, rlimits, `noNewPrivileges`, capability sets, read-only rootfs,
  masked and read-only paths, device nodes, sysctls.
- Seccomp (including argument filters) needs `libseccomp.so.2` in the guest and fails closed. AppArmor and SELinux process
  labels are applied fail-closed when requested. Device rules need cgroup v2 and `CONFIG_CGROUP_BPF`.
- `SCMP_ACT_NOTIFY` rules are served by an in-guest supervisor that denies with `EPERM` by default; the annotations
  `io.zyvor.seccomp.notify.mode` (`deny`, `continue`, `addfd`) and `io.zyvor.seccomp.notify.errno` change that. `NOTIFY` as the
  default action, or on `sendmsg`, is rejected.
- `linux.mountLabel` needs an SELinux guest with `libselinux.so.1`; it conflicts with an existing `context=` mount option.
  The Pod rootfs's own virtiofs mount is not relabelled.
- Run `scripts/preflight-secure-containers-set11.sh` in the guest image before enabling NOTIFY profiles, and
  `scripts/e2e-secure-containers-security.sh` on the target node. Details: [Set 11](../../docs/secure-containers-set11.md).

## Recovery

On by default: ownership is journaled under `FLUXVM_CONTAINERD_STATE_DIR` (default `/run/fluxvm/containerd`) so a
replacement shim can recover. A corrupt journal fails closed to avoid duplicate Pod VMs. containerd's dead-shim supervision
is unchanged. [Set 6](../../docs/secure-containers-set6.md)
