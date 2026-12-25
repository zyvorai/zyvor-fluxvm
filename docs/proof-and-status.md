# Proof and status

We only claim what has been run. What is verified today, and the boundaries to know before you commit.

[Back to README](https://github.com/zyvorai/zyvor-fluxvm/blob/main/README.md)

<a id="maturity-whats-real-today"></a>

## Proof & status

We only claim what has been run. Every row links to how it was verified.

| Verified today | Evidence |
|---|---|
| **Kubernetes operator** reconciles real VMs, self-heals out-of-band deletes, and cleans up with no leaked QEMU | 9/9 checks on a real k3s cluster — [`scripts/test-kube-operator.sh`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/scripts/test-kube-operator.sh) |
| **Multi-host fleet**: central registry with load-aware placement | Two real, physically separate hosts — [docs/operations.md](operations.md#distributed-node-agent) |
| **Storage**: qcow2/raw, LVM thin, NBD, Ceph RBD | RBD verified against a real Rook Ceph cluster |
| **Networking**: user-mode NAT, TAP+bridge, netns+DHCP, macvtap | All four SSH-verified end to end in the regression tests |
| **Network Fabric** (TC/eBPF, schema v4) | **GA, primary default** (`mode = "ebpf"`, `required = true`; nftables via explicit `mode = "legacy"`). Deny-by-default policy: `sudo ./scripts/enable-network-fabric-ga.sh --restart` — [docs/primary-ebpf.md](primary-ebpf.md), — [docs/network-fabric.md](network-fabric.md) |
| **Bridge-less direct datapath** cuts the forwarding path | Measured host forwarding cost vs the bridge chain with the same policy program: **−31% latency, +60% 64 B packet rate** (Pod case). A veth stand-in on a shared node, TCP deltas within noise, no real guest — [method and raw data](direct-datapath.md#-measured-forwarding-cost) |

**FluxMesh (host-to-host personal cloud)** is built and unit-tested (`cargo test -p fluxvm-mesh`, 69 tests; the phase
scripts), but **not yet run on real hosts**: WireGuard reconcile, FluxDNS answers, enrollment between machines, key
rotation across peers, ACME against a CA, browser HTTP/3, router mapping and relay fallback with UDP blocked are all
unverified. It is not in the macOS package. See [docs/fluxmesh.md](fluxmesh.md#status).

**Know before you commit.** These are the boundaries, stated up front so you can size the fit:

- **Multi-tenant controls are opt-in, not a public-cloud boundary.** Create-path quotas use an O(1) ledger, `policy.require_catalog_names` rejects unsigned images, QEMU/Cloud Hypervisor children can take a log-mode seccomp filter (`FLUXVM_VMM_SECCOMP`), and AppArmor/SELinux profiles ship under `deploy/`. Per-tenant Firecracker uids need `[jailer] uid_range_start` / `uid_range_len`. Pause, resume, and delete do not hash images or scan the fleet. See [docs/PRODUCTION.md](PRODUCTION.md).
- **Secure Containers (containerd runtime-v2 shim) is GA**. Supported profile + flip runbook: [docs/secure-containers-supported-profile.md](secure-containers-supported-profile.md), [docs/secure-containers-flip-runtimeclass.md](secure-containers-flip-runtimeclass.md). Allowlisted hostPath is a virtiofs export when `FLUXVM_HOSTPATH_ALLOW` is set at sandbox create (symlink escape fails closed). Multus on the direct datapath fails closed. Live lab pack: [docs/benchmarks/evidence/sc-hotcake-bundle-20260926.txt](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/benchmarks/evidence/sc-hotcake-bundle-20260926.txt). Broader second-CNI under load still prefers `FLUXVM_SECOND_CNI_KUBECONFIG` —
  [docs/secure-containers.md](secure-containers.md).
- **Not KubeVirt-compatible, by design.** `kubectl-fluxvm` is the console/exec/pause/resume plugin and deletes the CR (the operator finalizes the VM). `GuestImage` HTTP sources are staged on the node and are not CDI DataVolumes; unsigned downloads are not promoted to a trusted catalog name. QEMU has a target receiver at `POST /v1/migration/receivers` (`-incoming defer`); Cloud Hypervisor stays fire-and-forget, and direct-datapath migration is refused. See [FAQ](faq.md#faq).
- **Boot and density numbers are a method plus archived samples, not a sizing SLA.** See the capacity table in [docs/PRODUCT_OVERVIEW.md](PRODUCT_OVERVIEW.md) and [docs/benchmarks/evidence/sc-hotcake-bundle-20260926.txt](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/benchmarks/evidence/sc-hotcake-bundle-20260926.txt). `scripts/record-baseline.sh` writes per-host records under `docs/benchmarks/evidence/`.

<a id="known-issues-on-linux"></a>

## Known issues on Linux

| Issue | State |
|---|---|
| Agent sandboxes and Firecracker fail on a default install: no guest kernel is present | Open on a default install by design: nothing is downloaded without you asking. Since 0.4.36, `sudo fluxctl kernel fetch` installs a pinned, SHA-256-verified kernel, `fluxctl doctor` warns when it is missing, and a create without one says so ([docs](operations.md)). Verified so far: unit tests and the checksum logic only. **Not yet run on a host with a real Firecracker VM.** `scripts/live-test-linux-backends.sh` (qemu, Cloud Hypervisor, Firecracker: start, stop, pause, snapshot, restore) is added but **not yet run on a host** |
| A create slower than the client's timeout was cancelled and rolled back | Fixed on `main` by [#1082](https://github.com/zyvorai/zyvor-fluxvm/pull/1082), after 0.4.32; not yet re-tested on a host |
| Power actions can take tens of seconds | Partly mitigated, cause not yet measured on a host. Stopping a **paused** QEMU VM always waited the full 10 s for a guest that cannot answer; fixed on `main` (unit-tested with fakes). Every stop now logs `vm stop timing` (lock wait, ask, grace wait, kill, teardown) and counts `fluxvm_vm_stop_*`, so the remaining delay can be attributed after a deploy; no host re-test yet |
| Memory use is under-reported after a restore | Cause found in code and fixed on `main` by [#1084](https://github.com/zyvorai/zyvor-fluxvm/pull/1084) (0.4.33): the VMM was moved into its cgroup after it had loaded the saved memory, and `/stats` reads that cgroup. The VMM now starts inside it (unit and cgroup tests prove the join before exec); **not yet re-tested on a host**, and a VM started before the fix needs one stop and start. Each start now logs the cgroup's memory (`vm start timing`) |
