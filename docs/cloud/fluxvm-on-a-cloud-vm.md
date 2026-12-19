# FluxVM on a cloud VM

**Status: unit-tested, never run on a real cloud.** The detection, the nested-virtualization preflight and the metadata
guard below are covered by tests that use fixture files and golden nftables rules. Nobody has run them on an AWS, GCP or
Azure instance, because no cloud account was used. Every vendor statement is **[verify]** against the vendor's current
page before you rely on it. Proof levels are defined in the [overview](README.md#proof-levels).

This page is the short runbook for a FluxVM host that is itself a virtual machine in a public cloud. Background and the
sizing reasoning are in [running on clouds](running-on-clouds.md) and [the FluxVM page](products/fluxvm.md); the
OpenTofu modules that create such a host are described in the [overview](README.md).

## What FluxVM does differently on a cloud VM

| Behaviour | Default | Where it is documented below |
|---|---|---|
| Recognise the cloud from DMI strings, **without calling any metadata service** | always, read-only | [Detection](#detection) |
| Read the instance type from the metadata service | **off**; only with `fluxctl doctor --probe-metadata` | [Optional probe](#optional-instance-type-probe) |
| Check that KVM can work, with a provider-specific fix | on a recognised cloud | [Preflight](#nested-virtualization-preflight) |
| Drop guest traffic to the metadata addresses | **on when a cloud is detected**, unchanged elsewhere | [The metadata guard](#the-metadata-guard) |
| Label the node `cloud=aws\|gcp\|azure` in fleet heartbeats | on a recognised cloud | [Fleet label](#fleet-label) |

A host that is not recognised as a cloud (bare metal, a laptop, another cloud, a hypervisor that leaves DMI empty)
prints the same `fluxctl doctor` report as before and installs no extra firewall rules.

## Prerequisites per cloud

You need `/dev/kvm` inside the VM. That means nested virtualization on a virtual instance, or a bare-metal instance.
Do not size from this table; it repeats [running on clouds](running-on-clouds.md#nested-virtualization-by-cloud), and every
row is **[verify]**.

| Cloud | What to pick | What to switch on | Not supported (as documented) |
|---|---|---|---|
| AWS | A nested-virtualization capable family, or a `.metal` instance. AWS documents selected 8th-generation Intel types (c8i, m8i, r8i) | `CpuOptions` `NestedVirtualization=enabled` at launch (not for `.metal`) | Graviton |
| GCP | An Intel family | Nested virtualization on the instance (`--enable-nested-virtualization`, or the `advancedMachineFeatures` property) | E2, Arm, most AMD (N4D is listed), most memory-optimized series; an organization policy can disable the feature |
| Azure | A size that supports it: Dv3/Dsv3, Ev3/Esv3; Dv4, Dv5, Ev4, Ev5 and Fsv2 are reported by third parties | Security type Standard (Trusted Launch is reported incompatible) | B-series, A-series |

Also needed, as on any Linux host: nftables installed (`nft`), the daemon running as root, and no public address for the
VM host. See [security and cost](security-and-cost.md#cloud-specific-hazards-to-design-out).

## Detection

`fluxctl doctor` reads `/sys/class/dmi/id/{sys_vendor,product_name,chassis_asset_tag,board_vendor,product_version,bios_vendor}`
and nothing else:

| Cloud | Rule |
|---|---|
| AWS | `sys_vendor`, `board_vendor` or `bios_vendor` is `Amazon EC2` (Nitro), or a Xen guest whose `product_version` contains `amazon`. A `product_name` ending in `.metal` is shown as a bare-metal instance |
| GCP | `product_name` is `Google Compute Engine` |
| Azure | `sys_vendor` is `Microsoft Corporation` **and** `chassis_asset_tag` is `7783-7084-3265-9085-8269-3286-77`. Hyper-V without that tag is not Azure |
| anything else | `unknown or bare metal` |

DMI strings can be spoofed by whoever controls the hypervisor, and by a nested guest. They are used here to decide
defaults and to print advice, not as proof of identity. Do not use them as an authorization signal.

### Optional instance-type probe

```
fluxctl doctor --probe-metadata
```

Only when a cloud was detected, and only with this flag, `doctor` makes one request (one second timeout, no proxy) to the
detected provider's metadata service: IMDSv2 token then `instance-type` on AWS (`X-aws-ec2-metadata-token-ttl-seconds`,
`X-aws-ec2-metadata-token`), `Metadata-Flavor: Google` on GCP, `Metadata: true` on Azure. If it fails, `doctor` prints a
`skip` line. Nothing else depends on the answer. On AWS, set the instance metadata options to IMDSv2 required with a hop
limit of 1 so that a container or guest cannot reach it even if the guard were off **[verify the current AWS guidance]**.

## Nested virtualization preflight

On a recognised cloud `doctor` adds a `nested-virt` line from `/dev/kvm`, the `vmx`/`svm` CPU flags and the
`kvm_intel`/`kvm_amd` `nested` module parameter.

| Observation | Result |
|---|---|
| `/dev/kvm` opens read-write | green. If the `nested` parameter is `N` it is yellow with a note, because that only matters when guests run their own hypervisor |
| No `vmx` or `svm` flag | the VM does not expose virtualization: the provider's fix below |
| Flags present, no `/dev/kvm` | `modprobe kvm_intel` (or `kvm_amd`), then the provider's fix if it still fails |
| `/dev/kvm` exists but cannot be opened | add the user to the `kvm` group, or run as root |

**Red or yellow.** A failure is red when a VM backend is installed on the host (`qemu-system-*`, `cloud-hypervisor` or
`firecracker` on `PATH`), because the host cannot do its job. Without a backend it is yellow.

The fix text follows [running on clouds](running-on-clouds.md#nested-virtualization-by-cloud):

- **AWS**: use an instance type that supports nested virtualization, or a `.metal` instance **[verify]**.
- **GCP**: enable nested virtualization on the instance; Intel families **[verify]**.
- **Azure**: use Dv3/Ev3 or newer sizes that support it, security type Standard **[verify]**.

Example, a GCP instance without nested virtualization and QEMU installed (illustrative; this exact output has not been
seen on a real VM):

```
$ fluxctl doctor --classic
...
ok    cloud-provider         Google Cloud (Compute Engine) (from DMI: sys_vendor=Google, product_name=Google Compute Engine)
FAIL  nested-virt            Google Cloud (Compute Engine): this VM does not expose vmx/svm, so KVM cannot work here; /dev/kvm: absent; cpu flags: vmx=no svm=no; kvm_intel/kvm_amd nested parameter: module not loaded
                             fix: Enable nested virtualization on the instance (Compute Engine: `--enable-nested-virtualization` ...) [verify]
```

The default `fluxctl doctor` list shows the same findings as "Cloud host", "Cloud virtualization" and "Metadata guard".

## The metadata guard

A guest whose traffic leaves through the host (NAT, the netns transport, a bridge) reaches the host's cloud identity if it
can ask `169.254.169.254` (AWS, GCP, Azure), `fd00:ec2::254` (AWS IPv6) or `168.63.129.16` (Azure wire server).
`fluxctl serve` therefore installs two small nftables tables of its own, `inet fluxvm_metadata_guard` and
`bridge fluxvm_metadata_guard`, each a `forward` hook at priority -10 with policy `accept` and two drop rules:

```
table inet fluxvm_metadata_guard {
    chain forward {
        type filter hook forward priority -10; policy accept;
        ip daddr { 169.254.169.254, 168.63.129.16 } counter drop
        ip6 daddr { fd00:ec2::254 } counter drop
    }
}
```

Only those addresses are dropped; other traffic, and other `169.254.x.x` addresses such as the netns transport range, are
untouched. The tables are separate from the per-VM sandbox policy tables, so applying or removing a VM's policy never
removes the guard.

Configuration, in `/etc/fluxvm.toml`:

```toml
[network]
block_metadata_from_guests = "auto"   # auto (default) | true | false
```

| Value | Effect |
|---|---|
| `"auto"` | on when DMI says AWS, GCP or Azure; nothing on other hosts |
| `true` | on everywhere (also useful for another cloud that uses the same addresses). If it cannot be installed the daemon **refuses to start** |
| `false` | off. On a recognised cloud the daemon logs a warning and `doctor` shows yellow |

On `auto`, a failure to install (for example no `nft`, or not root) is logged as an error and `doctor` reports red; the
daemon keeps running.

**Not covered.** QEMU user-mode networking opens connections as the QEMU process on the host. Its cgroup egress policy is
`loopback` by default ([qemu-egress](../qemu-egress.md)), which already blocks it; if you open that policy, the metadata
addresses are your decision to deny. Traffic from the host itself is not filtered. The userspace gateway used on macOS
(`fluxvm-usernet`) is not part of this change.

### Verify it

1. `sudo fluxctl doctor` (root, so nftables can be read) shows `metadata-guard  ok  active: ...`.
2. `sudo nft list table inet fluxvm_metadata_guard` and `sudo nft list table bridge fluxvm_metadata_guard` show the drop
   rules; the `counter` values rise when a guest tries.
3. From inside a guest on a NATed network: `curl -m 3 http://169.254.169.254/` must time out. A response means the guard
   is not in the path of that guest (for example a different network namespace or a macvtap guest that bypasses the
   host's forward hook): **treat it as a failure** and report it.

Steps 2 and 3 have never been run on a real cloud VM.

## Fleet label

`fluxvm-agent node` adds `cloud=aws`, `cloud=gcp` or `cloud=azure` (from DMI, no metadata call) to the labels in each
heartbeat, so a `nodeSelector` can steer by cloud ([fleet-ha](../fleet-ha.md)). A `--label cloud=...` you set yourself wins.
Region, zone and instance type are not labelled yet.

## What is proven and what is not

| Claim | Level |
|---|---|
| DMI fixtures for AWS (Nitro, Xen, metal), GCP, Azure, Hyper-V, QEMU and bare metal give the intended provider | unit-tested |
| Preflight levels and fix text per provider; red only when a backend is installed | unit-tested |
| `--probe-metadata` sends the documented headers and survives timeouts | unit-tested against a local fake server; the real services were never called |
| The nftables text for the guard | golden-tested; **never loaded into a kernel by this code on a cloud host**, and not loaded in CI |
| `doctor` guard check against `nft list table` output | parser tested on a fixture of the expected format |
| Everything on a real AWS, GCP or Azure VM | **not run** |
