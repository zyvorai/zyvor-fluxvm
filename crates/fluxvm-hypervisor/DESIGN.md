# FluxVM Design

## 1. Goal

Build a Type-2 VMM on Linux KVM that:

- Boots Linux in ~100–300 ms (direct kernel + virtio, no firmware).
- Can boot Windows via OVMF/UEFI + ACPI + virtio-win (slower boot than the Linux direct-boot path).
- Speaks virtio for net, block, vsock, balloon, rng, console.
- Uses TAP + optional `vhost-net` so packet processing stays in kernel.
- Has a tiny device surface (tens of kLOC of Rust).

## 2. Design goals: boot, footprint and I/O path

Runtime CPU of a warmed Linux guest under KVM is the same whichever VMM runs it,
because the silicon is the same. This VMM therefore optimizes boot, footprint
and I/O path, not "the CPU":

- Skip firmware for Linux (direct 64-bit kernel entry or PVH).
- Expose a small virtio device set instead of a legacy device model.
- Keep the VMM out of the packet path (`vhost-net`, `vhost-user`, io_uring).
- Stay memory-safe and small enough to jail (seccomp, namespaces).

## 3. Process and thread model

```
fluxvm process
├── control thread     HTTP/UDS API, config, snapshot
├── vmm / device thread  virtio kick handling, TAP read/write if no vhost
├── vCPU-0 thread      KVM_RUN
├── vCPU-1 thread      KVM_RUN
└── …                  one OS thread per vCPU
```

Rules:

- One VM per process (Firecracker model). Isolation is free.
- vCPU threads only handle MMIO/PIO exits that must be synchronous.
- Network RX from TAP is either:
  - **vhost-net**: kernel writes into guest virtqueues. Fast path.
  - **userspace virtio-net**: device thread copies frames. Simpler, slower.

## 4. Address space (x86_64 Linux microVM)

```
GPA
0x0000_0000  real-mode / identity (tiny, often unused if 64-bit boot)
0x000A_0000  VGA hole (leave unmapped — do not emulate VGA)
0x000F_0000  reserved
0x0010_0000  low RAM start for kernel if needed
0x0000_7000  zero page / boot params (Linux)
0x0020_0000  kernel load (typical)
…            guest RAM
0xFEB0_0000  MMIO window (virtio-mmio, ACPI if Windows)
0xFEE0_0000  local APIC (KVM in-kernel)
0xFEC0_0000  IOAPIC (KVM in-kernel)
```

KVM in-kernel PIC / IOAPIC / PIT / LAPIC stay in the kernel. Userspace does
**not** emulate them.

## 5. Device model

### Always (Linux microVM) — implemented in-tree

| Device         | Backend                         | Notes                                      |
|----------------|---------------------------------|--------------------------------------------|
| virtio-net     | TAP + optional `/dev/vhost-net` | `KVM_IRQFD`; rate limit via `--net-mbit-limit` |
| virtio-blk     | raw file                        | `KVM_IRQFD`; `--blk-mbit-limit`            |
| serial 16550   | stdio                           | COM1 GSI 4 irqfd (vm-superio / CH semantics) |
| virtio-rng     | `getrandom`                     | on by default (`--no-rng` to disable)      |
| virtio-balloon | `madvise(DONTNEED)` / touch      | on by default (`--no-balloon`)             |
| virtio-vsock   | host UDS (`--vsock-uds`)        | Firecracker unix model; CID via `--vsock-cid` |

Cmdline discovery: VMM appends `virtio_mmio.device=<size>@<base>:<irq>` like Firecracker.

### Extra for Windows (cloud-hypervisor SoT)

| Device        | Status                                                |
|---------------|-------------------------------------------------------|
| UEFI firmware | `--firmware` / `--guest windows` loads image          |
| ACPI tables   | RSDP/XSDT/FADT/MADT/MCFG; DSDT/AML still follow-up for full Windows |
| PCI ECAM      | `--pci` ECAM + virtio-net @ 00:01.0 BAR0 (H2); MSI-X/Windows → CH SoT |

### H4 (virtio-fs / migration / hotplug)

| Surface | Status |
|---|---|
| virtio-fs | `virtio_fs::attach` spawns/validates virtiofsd; MMIO device id 26 + tag config; CLI `--shared-dir` |
| Live migration | `migration::export_state` / `import_state` FLUXKVM1 dir bundles; API `MigrateExport`/`MigrateImport` |
| CPU hotplug | `hotplug::plan_add_vcpu` + `KvmVm::create_vcpu`; `--max-cpus`; API `HotplugCpu` |
| Disk hotplug | `hotplug::hotplug_disk` validates host image; API `HotplugDisk`; CLI `--extra-disk` |

Cloud Hypervisor remains the SoT for production shared-FS depth (full vhost-user queue bind under load).


## 6. Networking

```
guest TCP/IP
    → virtio-net driver
    → virtqueue (guest RAM)
    → vhost-net (kernel)  OR  fluxvm device thread
    → TAP  (e.g. tap0)
    → Linux bridge / macvtap / nftables NAT
    → physical NIC
```

Host setup:

```bash
sudo ip tuntap add dev tap0 mode tap user $USER multi_queue
sudo ip link set tap0 master br0
sudo ip link set tap0 up
```

Performance knobs that actually matter:

1. `vhost=on` — kernel consumes virtqueues.
2. Multi-queue virtio-net (`MQ`) — one queue per vCPU.
3. Guest offloads: TSO/GSO/csum. Windows virtio-win historically has LSO bugs;
   test and disable LSO on Windows if TX is ~Mbps.
4. `busy_poll` / `SO_BUSY_POLL` on TAP for latency.
5. Rate limiter (token bucket) in VMM to stop noisy neighbors.

User-mode net (slirp / passt / gvproxy) is for unprivileged hosts. It will
never beat TAP+vhost.

## 7. Boot paths

### Linux fast path (target: <200 ms to userspace with tiny kernel)

1. Map RAM.
2. Load `vmlinux` ELF or `bzImage` with `linux-loader`.
3. Write `boot_params` zero page (x86).
4. Init ramdisk at chosen GPA.
5. Set RIP = kernel entry, RSI = boot_params, long mode already on
   (or use PVH).
6. `KVM_RUN`.

No BIOS. No option ROMs. Kernel must be built with virtio-mmio or virtio-pci
and a small config (`vmlinux` + virtio + ext4 + net).

### Windows path

1. Load OVMF.fd into flash GPA.
2. Expose ACPI + PCI config space + virtio-pci.
3. Attach virtio-blk with NTFS image or installer ISO.
4. Guest needs virtio-win drivers (inbox on newer Server, or inject).
5. Expect seconds of boot, not 125 ms. Still little device work
   (no legacy device model).

## 8. Exit handling

```
loop {
    match vcpu.run() {
        IoOut { port, data } => pio_bus.write(port, data),
        IoIn  { port }       => pio_bus.read(port),
        MmioWrite { addr }   => mmio_bus.write(addr),
        MmioRead  { addr }   => mmio_bus.read(addr),
        Shutdown | Hlt       => break,
        Intr                 => continue,  // interrupt window
        InternalError        => abort,
    }
}
```

Hot path: **zero exits** for ordinary guest userspace. Exits happen on
virtio notify (doorbell MMIO/PIO) and legacy serial.

Batch notifications. Do not handle one packet per exit if vhost is available.

## 9. Security

- One VM / process.
- Drop privileges after opening `/dev/kvm` and TAP.
- seccomp-bpf allowlist (`ioctl`, `KVM_*`, `read`/`write` on known fds,
  `io_uring`, `timerfd`, `epoll`).
- Landlock or chroot + mount namespace (jailer).
- No file-backed executable mappings of guest memory as host code.
- Rate-limit net and block.

## 10. Snapshot / restore (optional, high leverage)

For fast starts in practice, **restore a snapshot** of a booted guest.
Snapshot restore takes tens of milliseconds. Cold boot is the wrong metric
for agent sandboxes and functions.

## 11. Implementation phases

| Phase | Deliverable | Status |
|---|---|---|
| 0 | KVM VM + memory + vCPU + PIO/MMIO buses | **Done** |
| 1 | Serial + tiny 16-bit/64-bit test payload | **Done** |
| 2 | linux-loader + boot_params / PVH; serial console | **Done** |
| 3 | virtio-blk + virtio-net TAP | **Done** |
| 4 | vhost-net open + rate limits; TAP backend + mem-table/VRING GPA/KICK/CALL (H3) | **Done** (userspace pump fallback) |
| 5 | balloon, vsock, rng, irqfd, seccomp jailer + FLUXKVM1 **v3** virtio live-state | **Done** (lab snap; not FC-compatible) |
| 6 | Minimal ACPI + PCI ECAM + virtio-pci BAR0 + MSI-X + DSDT `PCI0` + firmware reset | **Done (tables)** — virtio-win boot unproven; CH remains production Windows VMM |

Boot hang past `init_zbud` is **resolved** (Firecracker-matched TSS/MSRs/FPU/LAPIC/serial). Lab snapshots: `FLUXKVM1` v3. See [README.md](README.md), [docs/kvm-density.md](../../docs/kvm-density.md), [docs/NEXT-FEATURES.md](../../docs/NEXT-FEATURES.md).

Windows tables (MSI-X, DSDT, firmware entry, ACPI reset) are in tree. Do not claim a virtio-win boot until a Windows guest is tested. Cloud Hypervisor stays the production Windows VMM. H4 (virtio-fs attach, FLUXKVM1 migration bundles, CPU/disk hotplug) is implemented in-tree.

## 12. What we will not implement

- TCG / software MMU / binary translation
- VGA / GPU emulation (use VFIO passthrough later if needed)
- USB, sound, floppy, PS/2 beyond reset (Linux USB passthrough is a QEMU concern; see [docs/USB-PASSTHROUGH.md](../../docs/USB-PASSTHROUGH.md))
- Live nested QEMU device compatibility
- A new guest Windows kernel

## 13. SMP implementation notes (in-tree KVM)

### Guest CPU topology

The host's CPUID describes the physical package, so `cpuid_topology.rs` (pure functions, unit-tested) rewrites what the guest sees: one package, one thread per core (`smt=false`, as Firecracker), `--cpus` cores.

- **Intel:** leaf 1 (initial APIC id, logical processors per package, HTT), leaf 4 (cores per package; L1/L2 private to a core, L3 shared by the package), leaves `0xB` and `0x1F` (SMT and core levels, x2APIC id in EDX, terminating sub-leaf; the host's are replaced, not zeroed).
- **AMD** (vendor-gated): `0x80000008` (core count, APIC id size), `0x8000001E` (extended APIC id, core id, threads per core), and `0x80000001` ECX[22] (TopologyExtensions, forced on — without it Linux's `amd_get_topology()` never reads `0x8000001E` at all). Bit-for-bit cross-checked against the AMD64 APM Vol.3, `arch/x86/kernel/cpu/amd.c` (`amd_get_topology`, `bsp_init_amd`), and Firecracker's `cpuid/amd/normalize.rs`; unit-tested for every core count 1–128 against an independent decoder that mirrors the kernel's own parsing (`cpuid_topology.rs` tests). **Verified booting a real guest** (`scripts/test-kvm-topology-amd-spoof.sh`, 2026-09-29): since this hypervisor synthesizes every CPUID leaf rather than passing the host's through, it can present `AuthenticAMD` to the guest on this Intel lab host and exercise the guest kernel's real AMD topology-detection path end to end — 1/2/4 vCPUs, 6 runs, all passed (`vendor_id=AuthenticAMD`, correct `core_id`/siblings/`nproc`). **Still genuinely unverifiable without real AMD hardware:** AMD-specific MSRs, cache/TLB leaves `0x8000001D`/`0x80000006`, errata, and power management — none of which this CPUID-only approach can represent.
- **Verified in the guest** (`scripts/test-kvm-topology.sh`, 1/2/4/8 vCPUs): `physical_package_id` is 0 everywhere, `core_id` is 0..N-1, `thread_siblings_list` is the CPU itself, `core_siblings_list` is `0-(N-1)`, `nproc` is N.
- **vCPU headroom:** every vCPU up to `max_cpus` is created at boot, so the leaves describe that set (see "CPU hotplug" in the [README](README.md#smp-and-cpu-hotplug)).

AP parking: with the in-kernel irqchip KVM creates non-BSP vCPUs `KVM_MP_STATE_UNINITIALIZED` by itself, so `create()`/hotplug no longer call `KVM_SET_MP_STATE`; they verify the state after setup and log `parking it` if a KVM ever disagrees (not seen on the lab kernel). Snapshot restore still sets MP state explicitly.

Root causes found while getting there, kept so they are not re-derived:

1. **Guest CPUID topology (the real AP crash).** With >1 vCPU the AP panicked in `start_secondary` (`Package 1 of CPU 1 exceeds BIOS package data 1`, `kernel BUG at arch/x86/kernel/cpu/common.c:1276`) and the `reboot=k` path turned that into a silent triple fault. Linux derives the package/thread topology from CPUID leaf 1 (HTT bit, logical processor count in EBX[23:16]) and leaf 4 (EAX[31:26], cores per package). `setup_cpuid` now presents the guest's own topology (see "Guest CPU topology" above), matching Firecracker's `cpuid.normalize()`. The panic text was recovered by decoding the AP's own 0x3f8 writes; nothing reaches the console because BSP and AP serial output interleave.
2. **`KVM_SET_IDENTITY_MAP_ADDR` was never called.** Intel VMX hosts with an in-kernel irqchip need it alongside `KVM_SET_TSS_ADDR` so an AP can run in real mode after SIPI (Firecracker/crosvm/cloud-hypervisor all call both).
3. **`KVM_RUN` returning `EAGAIN` is not an error.** For a not-yet-runnable vCPU (freshly SIPI'd AP) the kernel blocks and then returns `-EAGAIN` by design; retrying is correct. `run_once` treats it like `EINTR`.
4. **AP virtio notifies were dropped.** Only the BSP drained the per-device pending-notify flag, so once the guest issued a block request from CPU 1 the boot stalled after the first request. Fixed properly by the ioeventfd design below (an intermediate AP-to-BSP signal hack was replaced by it).

Ruled out: host oversubscription, nested virtualization, vCPU register state, and retry timing alone.

### Pause barrier

Same shape as Firecracker (`Pause` event + signal kick + `Paused` reply from every vCPU thread), Cloud Hypervisor (per-vCPU paused flag) and QEMU (`pause_all_vcpus`), implemented in `pause.rs`:

1. The controller sets `paused`, bumps the pause epoch, and kicks every vCPU: `immediate_exit = 1` on its `kvm_run` page plus a `SIGUSR1` (no-op handler) to its thread, so even a vCPU sleeping in an in-kernel HLT (or an AP still waiting for SIPI) leaves `KVM_RUN`. It re-kicks until the barrier completes.
2. Each vCPU loop clears `immediate_exit` and *then* re-checks `paused`, so a pause that races the check still forces the next `KVM_RUN` to return instead of sleeping in the guest.
3. Each AP parks in userspace and acknowledges the current epoch; the BSP publishes the quiesced epoch only once every AP has acknowledged, so a snapshot never sees a vCPU still running. Pausing times out with an error if any vCPU fails to park.

Snapshot format is `FLUXKVM1` v5: v4 (v3 plus one `KVM_MP_STATE` per vCPU so restored APs come back runnable) followed by tagged, length-prefixed sections (`[tag u32][len u32][payload]`, unknown tags skipped) holding full-fidelity KVM state:

* per vCPU: XSAVE (`KVM_GET_XSAVE2` when `KVM_CAP_XSAVE2` reports more than 4 KiB), XCRS, every MSR in `KVM_GET_MSR_INDEX_LIST` (including `TSC`/`TSC_DEADLINE`), LAPIC, vCPU events, debug registers, TSC kHz;
* per VM: `kvmclock`, PIC master/slave + IOAPIC (`KVM_GET_IRQCHIP`), PIT2.

Restore applies VM state first, then per vCPU sregs, regs, XSAVE, XCRS, LAPIC, TSC kHz, MSRs (skip-and-continue over MSRs the destination rejects), events and debug registers. The guest clock is restored without `KVM_CLOCK_REALTIME`/`HOST_TSC`, so the guest resumes from the instant it was paused rather than jumping forward by the wall time spent in the snapshot. v1-v4 files still load but restore registers only and print a warning; `preflight_restore` rejects a v5 file whose sections are missing or incomplete. Shutting down a guest (including the old guest during a restore) now kicks every vCPU out of `KVM_RUN` until its thread exits, so an idle vCPU can no longer hang the restore. `scripts/test-kvm-snapshot-progress.sh` (`VCPUS=1|2`, `MODE=v4` for the register-only comparison) proves the restored guest rewinds, keeps its clock and timers, and keeps doing checksummed disk I/O.
 The pause and snapshot smokes take `VCPUS=N` and verify each AP parked once per pause (`[kvm] vcpuN paused`), 12 back-to-back cycles at 4 vCPUs, and that a restored 2/4-vCPU guest does not crash after resume.

### Virtio queue servicing

Every virtio-mmio `QueueNotify` register (offset `0x50`) is bound with `KVM_IOEVENTFD` to one eventfd per device queue, matched on the queue index -- the same approach as Firecracker and Cloud Hypervisor. A guest notify from *any* vCPU completes in the kernel and wakes a dedicated worker thread (`queue_service.rs`); no vCPU exits to userspace for it, so it does not matter which CPU the guest happens to notify from, and simultaneous notifies for different queues can no longer coalesce into one pending slot. Completions go back through the existing `KVM_IRQFD` interrupts.

The worker and everything it touches (guest RAM alias, backends, rate limiters, TAP/vhost) live in one `QueueService` behind a mutex. Snapshot dumps take that lock so device state and RAM are consistent while paused. The same worker waits on the host end of vsock (the listening socket and each connection), so host-initiated traffic does not depend on any vCPU leaving `KVM_RUN`: an idle guest halts inside the kernel. A failed `KVM_IOEVENTFD` registration fails VM creation rather than silently dropping notifies. The worker is spawned after the jailer/seccomp setup and uses only `poll`/`read`/`futex` beyond what the vCPU threads already need (checked with `strace -f` against the allowlist).

`scripts/test-kvm-smp-boot.sh` covers it: it boots N vCPUs (`CPUS=2|4|8`), and its probe runs one `dd` reader per CPU so notifies arrive from every vCPU at once. Verified on real hardware at 2, 4 and 8 vCPUs.

## 14. Fixed: guests froze at `Run /sbin/init`

Every control-plane-launched VM (`guest.rs`, the real path
`fluxvm.service` uses for `fluxvm_engine = "kvm"`) used to have its vCPU
execution silently and permanently freeze the instant the guest kernel
logged `Run /sbin/init` — indistinguishable from a hang, and the guest's
real agent never got to run. Root cause: `run_until()`'s serial-log
string-match break (a CLI `--guest` demo/smoke-test convenience) was
unconditionally shared by the production boot path too. Fixed by gating
it behind an explicit `exit_on_boot_marker` flag, true only for the CLI
demo entry point. This was never caught before because the (also now
fixed) `init_zbud` kernel hang meant no VM ever reached that point.
