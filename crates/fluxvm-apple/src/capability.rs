// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! One table of what the Apple backend supports, shared with Kairon's `buildCreateRequest`.

use anyhow::{Result, bail};
use fluxvm_core::model::{CreateVmRequest, NetworkSpec, StorageBackend};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub feature: &'static str,
    pub supported: bool,
    pub note: &'static str,
    /// Minimum macOS major version of the host for this feature; `None` means the runner floor (macOS 14).
    pub min_macos: Option<u32>,
}

/// The macOS major version the runner itself needs.
pub const RUNNER_MIN_MACOS: u32 = 14;

const fn yes(feature: &'static str, note: &'static str) -> Capability {
    Capability {
        feature,
        supported: true,
        note,
        min_macos: None,
    }
}
/// A supported feature that needs a newer host than the runner floor.
const fn yes_min(feature: &'static str, min_macos: u32, note: &'static str) -> Capability {
    Capability {
        feature,
        supported: true,
        note,
        min_macos: Some(min_macos),
    }
}
const fn no(feature: &'static str, note: &'static str) -> Capability {
    Capability {
        feature,
        supported: false,
        note,
        min_macos: None,
    }
}

impl Capability {
    /// The macOS major version this feature needs on the host.
    pub fn required_macos(&self) -> u32 {
        self.min_macos.unwrap_or(RUNNER_MIN_MACOS)
    }
}

pub const CAPABILITIES: &[Capability] = &[
    yes("vcpus", "any count the host allows"),
    yes("memory_mib", "checked against the host"),
    yes(
        "disk (raw image, APFS clone)",
        "qcow2 is converted to raw while cloning (needs qemu-img); named images: debian-13, debian-12, ubuntu-24.04",
    ),
    yes("cloud_init", "NoCloud seed built with hdiutil"),
    yes(
        "network user (NAT)",
        "guest reachable by its address; TCP port forwards relay from 127.0.0.1",
    ),
    yes(
        "bridged networking",
        "VZ bridge to host interface; useful for Mac Studio 10GbE; needs com.apple.vm.networking",
    ),
    yes(
        "shared folders (virtiofs)",
        "Linux: tags fs0, fs1, …; macOS 13+: VZ macOS automount share",
    ),
    yes(
        "Retina / dynamic multi-display",
        "1-8 macOS displays, configurable up to 5K each",
    ),
    yes("Linux clipboard", "SPICE port; guest needs spice-vdagent"),
    yes_min(
        "vmnet custom network",
        26,
        "macOS 26+ shared/host-only network, DHCP reservation, TCP/UDP forwards; named networks are shared across VMs through the fluxvm-vmnetd broker; needs the restricted com.apple.vm.networking entitlement (an Apple provisioning profile), so it is refused without it and unverified end to end",
    ),
    yes(
        "usernet gateway",
        "Linux guests: userspace NAT (fluxvm-usernet) with egress/DNS policy, port forwards and flow observability in /v1/netobs; verified on an M4 (DHCP, DNS, TCP egress, TCP and UDP forwards, policy, live netobs)",
    ),
    yes_min(
        "custom Virtio device",
        27,
        "macOS 27+ Linux guests; provider/delegate, bounded control queue, guest-memory mapping probe",
    ),
    yes(
        "memory balloon",
        "runtime VZ balloon exposed through FluxVM balloon API",
    ),
    yes_min(
        "ASIF overlay",
        27,
        "macOS 27+ DiskImageKit sparse write layer",
    ),
    yes_min(
        "USB mass-storage hotplug",
        15,
        "macOS 15+ XHCI attach/detach",
    ),
    yes_min(
        "macOS 27 provisioning",
        27,
        "first-boot user/autologin/Remote Login",
    ),
    yes(
        "audio output / microphone",
        "Virtio sound; microphone is opt-in",
    ),
    yes(
        "Linux Rosetta",
        "optional VZLinuxRosettaDirectoryShare; host must have Rosetta available",
    ),
    yes_min(
        "nested virtualization",
        15,
        "Linux guests only, when VZGenericPlatformConfiguration reports support",
    ),
    yes_min(
        "USB controller",
        15,
        "XHCI controller configured for VZ USB mass-storage/passthrough hotplug",
    ),
    yes("serial console", "VM log and /v1/vms/{id}/serial"),
    yes("pause / resume", "Virtualization.framework"),
    yes(
        "graceful shutdown / stop",
        "ACPI power button, then force stop",
    ),
    yes(
        "guest agent over vsock",
        "needs the guest agent in the image; proxied like Firecracker",
    ),
    yes(
        "guest agent over vsock, macOS guests (apple.macos_vsock)",
        "EXPERIMENTAL, opt-in: adds a virtio-socket device to a macOS guest. Verified on an Apple M4 with a macOS 27.0.1 guest: the LaunchDaemon agent (crates/fluxvm-guest-agent/macos) answers ping, exec and file transfer over vsock and enforces its token; exec policies are refused (Linux only). Exec and files fall back to SSH when the agent does not answer",
    ),
    yes(
        "macOS guests",
        "installed from an IPSW through the API (apple.install) or cloned from a prepared template; see docs/macos.md",
    ),
    no(
        "tap / macvtap / netns / eBPF networking",
        "Linux kernel features",
    ),
    no("UDP port forwards", "only TCP is relayed"),
    no(
        "NUMA, hugepages, cpuset, vfio",
        "no such controls on Apple silicon",
    ),
    yes_min(
        "EFI Secure Boot",
        27,
        "macOS 27+ Linux EFI guests: Apple or custom platform key, Microsoft or custom KEK/db/dbx",
    ),
    no(
        "virtio-input devices, GDB debug stub, guest battery, macOS guest clipboard",
        "no public API in the macOS 27 SDK (keyboards and pointers are USB or Mac devices, and the Spice clipboard port only serves guests that run a Spice agent, which is Linux); not something FluxVM can add",
    ),
    no(
        "TPM, confidential profiles",
        "not offered by Virtualization.framework",
    ),
    no(
        "hotplug (cpu, memory, disks, nics)",
        "not supported by Virtualization.framework; the exception is USB mass-storage disks, which attach and detach live",
    ),
    no(
        "top-level data_disks and cdroms",
        "use apple.extra_disks (image, block, NBD; virtio, NVMe, USB) or apple.media instead",
    ),
    no(
        "firmware overrides",
        "EFI from the disk, or direct kernel boot for Linux guests",
    ),
    yes(
        "snapshots of running VMs",
        "memory, devices and disk; restore from a stopped VM; needs an unlocked login session",
    ),
    yes(
        "fork of a running Linux guest (POST /v1/vms/{id}/fork)",
        "N children restored from one saved state with APFS clones; each needs its own network (mode none, or apple.usernet without port forwards); macOS guests and extra disks are refused; needs an unlocked login session",
    ),
    no("live migration", "not implemented"),
    no(
        "GPU passthrough",
        "macOS guests get Metal-accelerated paravirtual graphics; Linux guests a 2D virtio display",
    ),
];

fn parse_v4(what: &str, v: &str) -> Result<std::net::Ipv4Addr> {
    v.parse::<std::net::Ipv4Addr>()
        .map_err(|_| anyhow::anyhow!("apple.vmnet {what} {v:?} is not a valid IPv4 address"))
}

/// Admission checks for a custom vmnet network (addresses only; macOS 26+ is checked by the runner).
fn validate_vmnet(v: &fluxvm_core::model::AppleVmnetSpec) -> Result<()> {
    if let Some(name) = &v.name {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !valid {
            bail!("apple.vmnet.name must be 1..=64 of a-z/A-Z/0-9/._-");
        }
    }
    let subnet = u32::from(parse_v4("subnet", &v.subnet)?);
    let mask = u32::from(parse_v4("mask", &v.mask)?);
    let host_bits = !mask;
    if mask == 0 || host_bits & host_bits.wrapping_add(1) != 0 {
        bail!("apple.vmnet mask {:?} is not a contiguous netmask", v.mask);
    }
    // A /31 or /32 leaves no room for a host, gateway and guest.
    if host_bits < 3 {
        bail!("apple.vmnet mask {:?} leaves no room for guests", v.mask);
    }
    let in_net = |what: &str, raw: &str| -> Result<u32> {
        let a = u32::from(parse_v4(what, raw)?);
        if a & mask != subnet & mask {
            bail!(
                "apple.vmnet {what} {raw} is outside {}/{}",
                v.subnet,
                v.mask
            );
        }
        Ok(a)
    };
    // The macOS SDK's vmnet network configuration has no DHCP pool setter (only reservations), so a custom
    // range cannot be honoured; refuse it rather than silently ignore it.
    if v.dhcp_start.is_some() || v.dhcp_end.is_some() {
        bail!("apple.vmnet dhcp_start/dhcp_end are not supported by vmnet; use reserved_ip");
    }
    if let Some(ip) = &v.reserved_ip {
        in_net("reserved_ip", ip)?;
    }
    for f in &v.forwards {
        if !matches!(f.protocol.to_ascii_lowercase().as_str(), "tcp" | "udp") {
            bail!("apple.vmnet forward protocol must be tcp or udp");
        }
        if f.host_port == 0 || f.guest_port == 0 {
            bail!("apple.vmnet forward ports must be nonzero");
        }
        in_net("forward guest_ip", &f.guest_ip)?;
    }
    if v.disable_dhcp && v.reserved_ip.is_some() {
        bail!("apple.vmnet reserved_ip needs DHCP; drop disable_dhcp");
    }
    if let Some(p) = &v.ipv6_prefix {
        let ok = p.split_once('/').is_some_and(|(addr, len)| {
            addr.parse::<std::net::Ipv6Addr>().is_ok()
                && len.parse::<u8>().is_ok_and(|l| (1..=128).contains(&l))
        });
        if !ok {
            bail!("apple.vmnet ipv6_prefix {p:?} must look like fd00:1::/64");
        }
    }
    if v.mtu.is_some_and(|m| !(1280..=9000).contains(&m)) {
        bail!("apple.vmnet mtu must be 1280..=9000");
    }
    if let Some(i) = &v.external_interface {
        if v.mode != fluxvm_core::model::AppleVmnetMode::Shared {
            bail!("apple.vmnet external_interface needs mode shared");
        }
        if i.is_empty() || i.len() > 15 || !i.bytes().all(|b| b.is_ascii_alphanumeric()) {
            bail!("apple.vmnet external_interface {i:?} is not an interface name such as en0");
        }
    }
    Ok(())
}

/// EFI Secure Boot (macOS 27+) is applied to the EFI variable store, so it needs a Linux guest that boots EFI.
fn validate_secure_boot(req: &CreateVmRequest, macos_guest: bool) -> Result<()> {
    let keys = req.apple.as_ref().and_then(|a| a.efi_secure_boot.as_ref());
    if req.secure_boot != Some(true) {
        if keys.is_some() {
            bail!("apple.efi_secure_boot needs secure_boot: true");
        }
        return Ok(());
    }
    if macos_guest {
        bail!("secure_boot is for Linux guests; macOS guests always boot securely");
    }
    if req.kernel.is_some() {
        bail!("secure_boot needs EFI boot from the disk; direct kernel boot bypasses the firmware");
    }
    if let Some(k) = keys {
        for p in k
            .platform_key
            .iter()
            .chain(&k.kek)
            .chain(&k.db)
            .chain(&k.dbx)
        {
            if !p.is_absolute() {
                bail!(
                    "apple.efi_secure_boot path {} must be absolute",
                    p.display()
                );
            }
        }
    }
    Ok(())
}

/// Rejects, with a specific message, any request feature the Apple backend cannot honour.
/// Virtio console ports per VM (one console device holds them all).
pub const MAX_CONSOLE_PORTS: usize = 8;

/// A console port name: it becomes `/dev/virtio-ports/<name>` in the guest and part of a socket path on the host.
pub fn valid_console_port(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        })
}

/// One `apple.extra_disks` entry: the fields its `kind` needs and nothing it cannot use.
pub fn validate_disk(d: &fluxvm_core::model::AppleDisk) -> Result<()> {
    use fluxvm_core::model::{AppleDiskCaching, AppleDiskKind, AppleDiskSync};
    if let Some(n) = &d.name {
        let ok = !n.is_empty()
            && n.len() <= 32
            && n != "root"
            && n.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
        if !ok {
            bail!("disk name {n:?}: 1-32 of a-z, 0-9, - and _, and not \"root\"");
        }
    }
    match d.kind {
        AppleDiskKind::Image => {
            if !d.path.is_absolute() {
                bail!(
                    "apple.extra_disks path {} must be absolute",
                    d.path.display()
                );
            }
        }
        AppleDiskKind::Block => {
            if !d.path.starts_with("/dev") || d.path.components().count() != 3 {
                bail!(
                    "a block disk's path must be a device such as /dev/disk4, not {}",
                    d.path.display()
                );
            }
        }
        AppleDiskKind::Overlay => {
            let overlay = d.overlay.as_deref().unwrap_or(std::path::Path::new(""));
            for (what, p) in [
                ("path (the base image)", d.path.as_path()),
                ("overlay", overlay),
            ] {
                if !p.is_absolute() {
                    bail!(
                        "an overlay disk's {what} must be an absolute path, not {}",
                        p.display()
                    );
                }
                // `fluxvm-blockd serve --export name=base,overlay=...` is comma separated.
                if p.to_string_lossy().contains(',') {
                    bail!(
                        "an overlay disk's paths cannot contain a comma: {}",
                        p.display()
                    );
                }
            }
            if overlay == d.path {
                bail!("an overlay disk's overlay must differ from its base path");
            }
            if d.iops == Some(0) || d.bps == Some(0) {
                bail!("iops and bps must be at least 1 (leave them out for no limit)");
            }
        }
        AppleDiskKind::Nbd => {
            let url = d.url.as_deref().unwrap_or("");
            let scheme = url.split_once("://").map(|(s, _)| s);
            if !matches!(scheme, Some("nbd" | "nbds" | "nbd+unix" | "nbds+unix")) {
                bail!(
                    "an nbd disk needs url nbd://host:port/export (or nbds, nbd+unix, nbds+unix), not {url:?}"
                );
            }
            if !d.path.as_os_str().is_empty() {
                bail!("an nbd disk takes url, not path");
            }
        }
    }
    if d.kind != AppleDiskKind::Nbd && d.url.is_some() {
        bail!("url is for nbd disks");
    }
    if d.kind != AppleDiskKind::Overlay
        && (d.overlay.is_some() || d.iops.is_some() || d.bps.is_some())
    {
        bail!("overlay, iops and bps are for overlay disks");
    }
    if let Some(id) = &d.block_device_id {
        if d.controller != fluxvm_core::model::AppleDiskController::Virtio {
            bail!("block_device_id needs the virtio controller");
        }
        if id.is_empty() || id.len() > 20 || !id.bytes().all(|b| b.is_ascii_graphic()) {
            bail!("block_device_id {id:?}: 1-20 printable ASCII characters");
        }
    }
    if d.kind != AppleDiskKind::Image {
        if d.caching != AppleDiskCaching::Automatic {
            bail!("caching applies to image disks only");
        }
        if d.sync == AppleDiskSync::Fsync {
            bail!("sync fsync applies to image disks only; use full or none");
        }
    }
    Ok(())
}

/// Ports the runner uses itself, or that a guest's own services expect (sshd over vsock).
const RESERVED_VSOCK_PORTS: [u32; 4] = [22, 3128, 7790, 7791];

/// The port of an `apple.vsock_services[].tcp` target. Only `127.0.0.1:<port>` (or `localhost:<port>`) with a port of
/// 1024 or more is accepted, so a guest can never be pointed at another machine, the LAN or a privileged port.
pub fn loopback_tcp_port(target: &str) -> Result<u16> {
    let bad = || {
        anyhow::anyhow!(
            "apple.vsock_services tcp target {target:?} must be 127.0.0.1:<port> with a port of 1024..=65535 (loopback only)"
        )
    };
    let (host, port) = target.rsplit_once(':').ok_or_else(bad)?;
    if host != "127.0.0.1" && host != "localhost" {
        return Err(bad());
    }
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    match port.parse::<u16>() {
        Ok(p) if p >= 1024 => Ok(p),
        _ => Err(bad()),
    }
}

/// `apple.host_gpu` reserves vsock port [`crate::runner::HOST_INFER_PORT`]; a conflicting entry is refused.
fn validate_host_gpu_vsock(services: &[fluxvm_core::model::AppleVsockService]) -> Result<()> {
    let port = crate::runner::HOST_INFER_PORT;
    if let Some(s) = services.iter().find(|s| s.port == port) {
        match &s.tcp {
            Some(_) => Ok(()),
            None => bail!(
                "apple.host_gpu needs vsock port {port} for the host inference relay; remove the conflicting vsock_services entry or drop host_gpu"
            ),
        }
    } else {
        Ok(())
    }
}

/// Ensure `apple.vsock_services` relays guest vsock [`crate::runner::HOST_INFER_PORT`] to
/// `127.0.0.1:{host_port}` on this Mac. Idempotent when the entry already matches.
pub fn wire_host_gpu(apple: &mut fluxvm_core::model::AppleSpec, host_port: u16) -> Result<()> {
    if !(1024..=65535).contains(&host_port) {
        bail!("apple host_infer_port must be 1024..=65535 (got {host_port})");
    }
    apple.host_gpu = true;
    let port = crate::runner::HOST_INFER_PORT;
    let target = format!("127.0.0.1:{host_port}");
    if let Some(s) = apple.vsock_services.iter_mut().find(|s| s.port == port) {
        match (&s.socket, &s.builtin, &s.tcp) {
            (None, None, Some(t)) if t == &target || t == &format!("localhost:{host_port}") => {
                s.tcp = Some(target);
            }
            (None, None, Some(t)) => {
                bail!(
                    "apple.host_gpu needs vsock port {port} → {target}, but vsock_services already has {t:?}"
                );
            }
            _ => {
                bail!(
                    "apple.host_gpu needs vsock port {port} for the host inference relay; remove the conflicting vsock_services entry"
                );
            }
        }
    } else {
        apple
            .vsock_services
            .push(fluxvm_core::model::AppleVsockService {
                port,
                socket: None,
                builtin: None,
                tcp: Some(target),
            });
    }
    Ok(())
}

fn validate_vsock_services(services: &[fluxvm_core::model::AppleVsockService]) -> Result<()> {
    if services.len() > 16 {
        bail!("apple.vsock_services allows at most 16 entries");
    }
    let mut seen = std::collections::BTreeSet::new();
    for s in services {
        if !(1024..=65535).contains(&s.port) || RESERVED_VSOCK_PORTS.contains(&s.port) {
            bail!(
                "apple.vsock_services port {} must be 1024..=65535 and not one of {:?}",
                s.port,
                RESERVED_VSOCK_PORTS
            );
        }
        if !seen.insert(s.port) {
            bail!("apple.vsock_services lists port {} twice", s.port);
        }
        match (&s.socket, &s.builtin, &s.tcp) {
            (None, None, Some(t)) => {
                loopback_tcp_port(t)?;
            }
            (Some(n), None, None) => {
                if n.is_empty()
                    || n.len() > 32
                    || !n.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'
                    })
                {
                    bail!("apple.vsock_services socket name {n:?} must match [a-z0-9_-]{{1,32}}");
                }
            }
            (None, Some(b), None) if b == "metadata" || b == "telemetry" => {}
            (None, Some(b), None) => {
                bail!("apple.vsock_services builtin {b:?} is not \"metadata\" or \"telemetry\"")
            }
            _ => bail!(
                "apple.vsock_services port {} needs exactly one of socket, builtin and tcp",
                s.port
            ),
        }
    }
    Ok(())
}

static HOST: std::sync::RwLock<Option<crate::host_caps::AppleHostCapabilities>> =
    std::sync::RwLock::new(None);

/// Installs (or clears) the live host capabilities that [`validate_request`] consults. The daemon sets them once from
/// `host_capabilities()`; with none installed, only the static table applies.
pub fn set_host_capabilities(caps: Option<crate::host_caps::AppleHostCapabilities>) {
    *HOST.write().unwrap_or_else(|e| e.into_inner()) = caps;
}

/// The host capabilities installed by [`set_host_capabilities`], if any.
pub fn current_host_capabilities() -> Option<crate::host_caps::AppleHostCapabilities> {
    HOST.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// One row of the capability table, judged against this Mac.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CapabilityStatus {
    pub feature: &'static str,
    /// The backend offers it at all (the static table).
    pub supported: bool,
    pub note: &'static str,
    /// Minimum macOS major version of the host.
    pub min_macos: u32,
    /// `Some(true)` usable on this Mac, `Some(false)` not, `None` when the host has not been probed.
    pub available_here: Option<bool>,
    /// Why it is not available here (macOS version, chip generation, entitlement), when it is not.
    pub reason: Option<String>,
}

/// The capability table judged against `host`: what a client can offer a user, and why a feature is greyed out.
pub fn capability_report(
    host: Option<&crate::host_caps::AppleHostCapabilities>,
) -> Vec<CapabilityStatus> {
    CAPABILITIES
        .iter()
        .map(|c| {
            let need = c.required_macos();
            let (available_here, reason) = if !c.supported {
                (Some(false), Some(c.note.to_string()))
            } else if let Some(h) = host {
                let have = macos_major(&h.os_version);
                let why = if let Some(have) = have.filter(|have| *have < need) {
                    Some(format!(
                        "needs macOS {need} or later; this Mac runs macOS {have}"
                    ))
                } else if c.feature == "nested virtualization" && !h.nested_virtualization {
                    Some("needs an M3 or later chip and macOS 15+".to_string())
                } else if (c.feature == "vmnet custom network" || c.feature == "bridged networking")
                    && h.vm_networking_entitlement == Some(false)
                {
                    Some(
                        "needs a runner signed with com.apple.vm.networking, which Apple grants only through a \
                         provisioning profile; use the usernet gateway or private networks instead"
                            .to_string(),
                    )
                } else if c.feature == "Linux Rosetta" && h.rosetta != "installed" {
                    Some(format!(
                        "Rosetta for Linux is not installed on this Mac ({})",
                        if h.rosetta.is_empty() { "unknown" } else { &h.rosetta }
                    ))
                } else {
                    None
                };
                (Some(why.is_none()), why)
            } else {
                (None, None)
            };
            CapabilityStatus {
                feature: c.feature,
                supported: c.supported,
                note: c.note,
                min_macos: need,
                available_here,
                reason,
            }
        })
        .collect()
}

/// The macOS major version in `os_version` as reported by `ProcessInfo` (`"Version 27.2 (Build 25C56)"`).
pub fn macos_major(os_version: &str) -> Option<u32> {
    let rest = &os_version[os_version.find(|c: char| c.is_ascii_digit())?..];
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn min_macos_of(feature: &str) -> u32 {
    CAPABILITIES
        .iter()
        .find(|c| c.feature == feature)
        .map_or(RUNNER_MIN_MACOS, Capability::required_macos)
}

/// The table features a request turns on, as `(request field, capability feature)`.
fn requested_features(req: &CreateVmRequest) -> Vec<(&'static str, &'static str)> {
    let mut out = Vec::new();
    if req.secure_boot == Some(true) {
        out.push(("secure_boot", "EFI Secure Boot"));
    }
    let Some(a) = &req.apple else { return out };
    if a.vmnet.is_some() {
        out.push(("apple.vmnet", "vmnet custom network"));
    }
    if a.custom_virtio {
        out.push(("apple.custom_virtio", "custom Virtio device"));
    }
    if a.asif_overlay {
        out.push(("apple.asif_overlay", "ASIF overlay"));
    }
    if a.nested_virtualization {
        out.push(("apple.nested_virtualization", "nested virtualization"));
    }
    if a.usb_controller || a.usb_controllers > 0 {
        out.push(("apple.usb_controller", "USB controller"));
    }
    if a.provision_username.is_some() || a.provision_auto_login || a.provision_remote_login {
        out.push(("apple.provision_*", "macOS 27 provisioning"));
    }
    out
}

/// Refuses requested features the host's macOS cannot provide, naming the real OS requirement.
fn validate_host(
    req: &CreateVmRequest,
    host: &crate::host_caps::AppleHostCapabilities,
) -> Result<()> {
    let have = macos_major(&host.os_version);
    for (field, feature) in requested_features(req) {
        let need = min_macos_of(feature);
        if let Some(have) = have
            && have < need
        {
            bail!(
                "{field} needs macOS {need} or later; this Mac runs macOS {have} ({})",
                host.os_version
            );
        }
    }
    // vmnet and bridged attachments need the restricted `com.apple.vm.networking` entitlement in the runner; without it the
    // VM starts and then Virtualization reports "Internal Network Error". Refuse up front, and say what to use instead.
    if host.vm_networking_entitlement == Some(false)
        && let Some(a) = &req.apple
    {
        let what = if a.vmnet.is_some() {
            Some("apple.vmnet")
        } else if a.bridge_interface.is_some() {
            Some("apple.bridge_interface")
        } else {
            None
        };
        if let Some(what) = what {
            bail!(
                "{what} needs a runner signed with com.apple.vm.networking, which this runner does not have (Apple grants it \
                 only through a provisioning profile; an ad-hoc build that claims it is killed at launch). Use apple.usernet \
                 for a controlled NAT, or apple.networks for private networks between guests"
            );
        }
    }
    if req.apple.as_ref().is_some_and(|a| a.nested_virtualization)
        && have.is_some()
        && !host.nested_virtualization
    {
        bail!(
            "apple.nested_virtualization is not supported by this Mac (needs an M3 or later and macOS 15+)"
        );
    }
    Ok(())
}

/// [`validate_request`] against explicit host capabilities (or none), for deterministic checks.
pub fn validate_request_with_host(
    req: &CreateVmRequest,
    host: Option<&crate::host_caps::AppleHostCapabilities>,
) -> Result<()> {
    validate_static(req)?;
    if let Some(h) = host {
        validate_host(req, h)?;
    }
    Ok(())
}

/// Admission: the static support table, plus the live host's macOS version when it has been installed with
/// [`set_host_capabilities`].
pub fn validate_request(req: &CreateVmRequest) -> Result<()> {
    let host = HOST.read().unwrap_or_else(|e| e.into_inner()).clone();
    validate_request_with_host(req, host.as_ref())
}

fn validate_static(req: &CreateVmRequest) -> Result<()> {
    macro_rules! reject {
        ($cond:expr, $msg:expr) => {
            if $cond {
                bail!("the vz backend does not support {}", $msg);
            }
        };
    }
    if let Some(apple) = &req.apple
        && apple.macos_vsock
        && !matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos)
    {
        bail!("apple.macos_vsock is for macOS guests (Linux guests always have a vsock device)");
    }
    if let Some(apple) = &req.apple
        && apple.self_control
        && matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos)
    {
        bail!(
            "apple.self_control needs a Linux guest (the in-guest relay is installed by cloud-init)"
        );
    }
    if let Some(apple) = &req.apple
        && apple.host_gpu
        && matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos)
    {
        bail!(
            "apple.host_gpu needs a Linux guest (the in-guest inference relay is installed by cloud-init)"
        );
    }
    if let Some(apple) = &req.apple {
        validate_vsock_services(&apple.vsock_services)?;
        if apple.host_gpu {
            validate_host_gpu_vsock(&apple.vsock_services)?;
        }
        if apple.usb_controllers > 4 {
            bail!("apple.usb_controllers must be 0-4");
        }
        let buses = apple.usb_controllers.max(1);
        for d in &apple.extra_disks {
            if let Some(b) = d.usb_bus {
                if d.controller != fluxvm_core::model::AppleDiskController::Usb {
                    bail!("usb_bus applies to the usb controller only");
                }
                if b >= buses {
                    bail!("usb_bus {b} needs apple.usb_controllers > {b}");
                }
            }
        }
    }
    if let Some(apple) = &req.apple
        && !apple.egress_allow.is_empty()
    {
        if !matches!(req.network, NetworkSpec::None) {
            bail!(
                "egress_allow needs network.mode = \"none\": with a network card the guest could bypass the proxy"
            );
        }
        for h in &apple.egress_allow {
            let host = h.strip_prefix("*.").unwrap_or(h);
            if host.is_empty()
                || host.starts_with('.')
                || !host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
            {
                bail!("egress_allow entry {h:?} is not a host name or *.suffix");
            }
        }
    }
    if let Some(apple) = &req.apple {
        if !(1..=8).contains(&apple.display_count) {
            bail!("apple.display_count must be 1..=8");
        }
        if !(800..=5120).contains(&apple.display_width) {
            bail!("apple.display_width must be 800..=5120");
        }
        if !(600..=2880).contains(&apple.display_height) {
            bail!("apple.display_height must be 600..=2880");
        }
        if !(72..=300).contains(&apple.display_ppi) {
            bail!("apple.display_ppi must be 72..=300");
        }
        crate::vznet::validate(&apple.networks)?;
        if !apple.networks.is_empty() {
            if matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos) {
                bail!("apple.networks is for Linux guests");
            }
            if !apple.egress_allow.is_empty() {
                bail!(
                    "apple.networks cannot be combined with egress_allow: another guest on the network could relay \
                     around the proxy"
                );
            }
        }
        if matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos)
            && (apple.rosetta || apple.nested_virtualization || apple.clipboard)
        {
            bail!(
                "apple.rosetta, apple.nested_virtualization and apple.clipboard are Linux-guest features"
            );
        }
        // The agent is a Linux binary in the image, but a macOS guest can run its own build as a LaunchDaemon over the
        // experimental vsock device (`apple.macos_vsock`), which the host then probes before falling back to SSH.
        if matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos)
            && !apple.macos_vsock
            && req.agent.as_ref().is_some_and(|a| a.enabled)
        {
            bail!(
                "agent.enabled on a macOS guest needs apple.macos_vsock: the agent is installed in the guest as a \
                 LaunchDaemon and reached over vsock (see docs/macos.md)"
            );
        }
        if let Some(m) = apple.nat_mtu {
            if !(576..=1500).contains(&m) {
                bail!(
                    "apple.nat_mtu must be 576..=1500 (Virtualization's NAT attachment has no larger MTU)"
                );
            }
            if matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos) {
                bail!("apple.nat_mtu is applied through cloud-init and needs a Linux guest");
            }
            if apple.usernet.is_some() || apple.vmnet.is_some() {
                bail!(
                    "apple.nat_mtu is for the Mac's NAT or a bridged card; use apple.usernet.mtu or apple.vmnet.mtu there"
                );
            }
        }
        if apple.bridge_interface.as_deref().is_some_and(str::is_empty) {
            bail!("apple.bridge_interface cannot be empty");
        }
        if apple.bridge_interface.is_some() {
            if !matches!(req.network, NetworkSpec::User { .. }) {
                bail!("apple.bridge_interface requires network.mode = \"user\"");
            }
            if let NetworkSpec::User { forwards } = &req.network
                && !forwards.is_empty()
            {
                bail!("TCP host forwards are only supported with Apple NAT, not bridge mode");
            }
        }
        if let Some(v) = &apple.vmnet {
            if apple.bridge_interface.is_some() {
                bail!("apple.vmnet and apple.bridge_interface are mutually exclusive");
            }
            if matches!(req.network, NetworkSpec::None) {
                bail!("apple.vmnet needs a network card; network.mode = \"none\" has none");
            }
            if let NetworkSpec::User { forwards } = &req.network
                && !forwards.is_empty()
            {
                bail!("with apple.vmnet use apple.vmnet.forwards, not network.forwards");
            }
            validate_vmnet(v)?;
            let mut seen = std::collections::HashSet::new();
            for f in &v.forwards {
                if !seen.insert((f.protocol.to_ascii_lowercase(), f.host_port)) {
                    bail!(
                        "apple.vmnet forwards host port {}/{} more than once",
                        f.host_port,
                        f.protocol
                    );
                }
            }
        }
        if let Some(u) = &apple.usernet {
            crate::usernet::validate(u, req, apple)?;
        }
        crate::macos_install::validate(req)?;
        if apple.custom_virtio && matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos) {
            bail!("apple.custom_virtio is a Linux-guest feature");
        }
        let any_provision = apple.provision_full_name.is_some()
            || apple.provision_username.is_some()
            || apple.provision_password_file.is_some()
            || apple.provision_auto_login
            || apple.provision_remote_login;
        if any_provision {
            if !matches!(apple.guest_os, fluxvm_core::model::AppleGuest::Macos) {
                bail!("Apple automated provisioning is for macOS guests only");
            }
            if apple
                .provision_username
                .as_deref()
                .is_none_or(str::is_empty)
                || apple
                    .provision_full_name
                    .as_deref()
                    .is_none_or(str::is_empty)
                || apple.provision_password_file.is_none()
            {
                bail!("macOS provisioning needs full name, username and provision_password_file");
            }
        }
    }
    match &req.network {
        NetworkSpec::None => {}
        NetworkSpec::User { forwards } => {
            reject!(
                forwards
                    .iter()
                    .any(|f| !f.protocol.eq_ignore_ascii_case("tcp")),
                "UDP port forwards (only tcp is relayed)"
            );
            // 127.0.0.1 and the NAT gateway are different addresses, so one port number may be used on each.
            let mut seen = std::collections::HashSet::new();
            for f in forwards {
                if f.host_port < 1024 {
                    bail!(
                        "the vz backend cannot forward host port {} (ports below 1024 need root)",
                        f.host_port
                    );
                }
                if !seen.insert((f.host_port, f.guests)) {
                    bail!("host port {} is forwarded more than once", f.host_port);
                }
            }
        }
        _ => bail!(
            "the vz backend supports only network mode `user` (NAT) or `none`; tap and macvtap are Linux features"
        ),
    }
    let macos_guest = req
        .apple
        .as_ref()
        .is_some_and(|a| a.guest_os == fluxvm_core::model::AppleGuest::Macos);
    reject!(
        macos_guest && (req.kernel.is_some() || req.initrd.is_some() || req.kernel_args.is_some()),
        "direct kernel boot for macOS guests"
    );
    if req.kernel.is_none() && (req.initrd.is_some() || req.kernel_args.is_some()) {
        bail!(
            "initrd and kernel_args need kernel (direct boot); without it the guest boots EFI from the disk"
        );
    }
    for p in [&req.kernel, &req.initrd].into_iter().flatten() {
        if !p.is_absolute() {
            bail!(
                "kernel and initrd must be absolute paths, got {}",
                p.display()
            );
        }
    }
    if let Some(apple) = &req.apple {
        if macos_guest && (apple.root_read_only || !apple.extra_disks.is_empty()) {
            bail!("apple.root_read_only and apple.extra_disks are Linux-guest features");
        }
        if apple.root_read_only && apple.asif_overlay {
            bail!("apple.root_read_only cannot be combined with apple.asif_overlay");
        }
        if macos_guest && !apple.console_ports.is_empty() {
            bail!("apple.console_ports is a Linux-guest feature");
        }
        if apple.console_ports.len() > MAX_CONSOLE_PORTS {
            bail!("at most {MAX_CONSOLE_PORTS} apple.console_ports");
        }
        let mut ports = std::collections::HashSet::new();
        for p in &apple.console_ports {
            if !valid_console_port(p) {
                bail!(
                    "console port {p:?}: 1-32 of a-z, 0-9, '.', '-' and '_', starting with a letter or digit"
                );
            }
            if !ports.insert(p) {
                bail!("console port {p} is listed twice");
            }
        }
        let mut names = std::collections::HashSet::new();
        for (i, d) in apple.extra_disks.iter().enumerate() {
            validate_disk(d)?;
            if !names.insert(d.name_at(i)) {
                bail!("apple.extra_disks name {} is used twice", d.name_at(i));
            }
        }
        // Two overlays on one file would have two servers writing it.
        let mut overlays = std::collections::HashSet::new();
        for d in &apple.extra_disks {
            if let Some(o) = &d.overlay
                && !overlays.insert(o)
            {
                bail!("apple.extra_disks overlay {} is used twice", o.display());
            }
        }
        if macos_guest && !apple.tagged_shares.is_empty() {
            bail!("apple.tagged_shares is a Linux-guest feature");
        }
        let mut tags = std::collections::HashSet::new();
        for s in &apple.tagged_shares {
            // virtiofs tags are at most 36 bytes; `fsN` is taken by shared_folders.
            let ok = !s.tag.is_empty()
                && s.tag.len() <= 36
                && s.tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                && !(s.tag.starts_with("fs") && s.tag[2..].bytes().all(|b| b.is_ascii_digit()))
                && s.tag != "rosetta";
            if !ok {
                bail!("apple.tagged_shares tag {:?} is invalid or reserved", s.tag);
            }
            if !tags.insert(s.tag.as_str()) {
                bail!("apple.tagged_shares tag {:?} is used twice", s.tag);
            }
            if !s.host_path.is_absolute() {
                bail!(
                    "apple.tagged_shares path {} must be absolute",
                    s.host_path.display()
                );
            }
        }
        if apple.init_config.is_some() {
            if macos_guest || req.kernel.is_none() {
                bail!(
                    "apple.init_config (an OCI sandbox) needs a Linux guest booted directly from `kernel`"
                );
            }
            if tags.contains(fluxvm_oci_init::config::META_TAG) {
                bail!(
                    "the {} share tag is reserved for apple.init_config",
                    fluxvm_oci_init::config::META_TAG
                );
            }
        }
    }
    reject!(req.firmware.is_some(), "firmware overrides");
    reject!(
        req.numa_node.is_some() || req.cpuset.is_some() || req.hugepages == Some(true),
        "NUMA, cpuset or hugepages"
    );
    reject!(!req.vfio_devices.is_empty(), "VFIO device passthrough");
    reject!(req.tpm == Some(true), "a TPM");
    validate_secure_boot(req, macos_guest)?;
    if let Some(apple) = &req.apple {
        if apple.recovery && !macos_guest {
            bail!("apple.recovery (start up from macOS Recovery) is for macOS guests");
        }
        if let Some(cache) = &apple.rosetta_cache {
            if !apple.rosetta {
                bail!("apple.rosetta_cache needs apple.rosetta");
            }
            let ok = cache == "default"
                || (cache.starts_with('/') && cache.len() <= 104)
                || (!cache.starts_with('/')
                    && !cache.is_empty()
                    && cache.len() <= 107
                    && cache.bytes().all(|b| b.is_ascii_graphic()));
            if !ok {
                bail!(
                    "apple.rosetta_cache must be \"default\", a guest socket path or an abstract socket name, not {cache:?}"
                );
            }
        }
    }
    for share in &req.shared_folders {
        if !share.host_path.is_dir() {
            bail!(
                "shared folder {} is not an existing directory on this Mac",
                share.host_path.display()
            );
        }
        if !share.guest_path.starts_with('/') {
            bail!(
                "shared folder guest_path {:?} must be absolute",
                share.guest_path
            );
        }
    }
    reject!(
        !req.data_disks.is_empty(),
        "data_disks (use apple.extra_disks)"
    );
    reject!(
        !req.cdroms.is_empty(),
        "cdroms (use apple.media for an installer image)"
    );
    reject!(req.hyperv, "Hyper-V enlightenments");
    reject!(
        req.qga.as_ref().is_some_and(|q| q.enabled),
        "the QEMU guest agent channel"
    );
    reject!(
        req.storage != StorageBackend::Default,
        "storage backends other than the default raw clone"
    );
    reject!(
        req.max_vcpus.is_some_and(|m| m > req.vcpus)
            || req.max_memory_mib.is_some_and(|m| m > req.memory_mib),
        "CPU or memory hotplug headroom"
    );
    reject!(req.loadvm_tag.is_some(), "resuming from a snapshot tag");
    reject!(!req.extra_args.is_empty(), "extra VMM arguments");
    reject!(
        req.net_mbit_limit.is_some()
            || req.net_pps_limit.is_some()
            || req.blk_mbit_limit.is_some()
            || req.blk_ops_limit.is_some(),
        "I/O rate limits"
    );
    if req.vcpus == 0 || req.memory_mib < 512 {
        bail!("the vz backend needs at least 1 vCPU and 512 MiB of memory");
    }
    Ok(())
}

use fluxvm_core::model::{CloudInitFile, CloudInitSpec, SharedFolder};

/// Appends the guest-side mount for each virtiofs share (tags `fs0`, `fs1`, … as the runner names them). The fstab
/// line, not just a one-shot `mount`, keeps the share across stop/start, when cloud-init's `runcmd` does not replay.
pub fn with_shared_folder_mounts(mut ci: CloudInitSpec, shares: &[SharedFolder]) -> CloudInitSpec {
    for (i, share) in shares.iter().enumerate() {
        let (tag, path) = (format!("fs{i}"), &share.guest_path);
        let opts = if share.read_only { "ro" } else { "defaults" };
        ci.runcmd.push(format!("mkdir -p {path}"));
        ci.runcmd.push(format!(
            "grep -qF ' {path} ' /etc/fstab || echo '{tag} {path} virtiofs {opts},nofail 0 0' >> /etc/fstab"
        ));
        ci.runcmd.push(format!("mount {path}"));
    }
    ci
}

/// Where the setting that only newer sshd knows goes: a file of its own, written only when the guest's sshd accepts it.
const SSHD_PENALTIES_CONF: &str = "/etc/ssh/sshd_config.d/11-fluxvm-penalties.conf";

/// `PerSourcePenalties` needs OpenSSH 9.8. An older sshd (Ubuntu 24.04, Debian 12) rejects a configuration that has it and does
/// not start, and where sshd is socket activated every connection then counts towards the socket's start limit until the guest
/// stops listening for good. So no file ever names the option before this sshd has accepted it on its command line (an unknown
/// one is refused by name there, even before host keys exist).
fn sshd_penalties_script() -> String {
    format!(
        "[ -x /usr/sbin/sshd ] || exit 0; f={SSHD_PENALTIES_CONF}; if /usr/sbin/sshd -t -o PerSourcePenalties=no 2>&1 | grep -q PerSourcePenalties; then rm -f $f; else mkdir -p ${{f%/*}} && echo 'PerSourcePenalties no' > $f; fi"
    )
}

/// systemd 256 and later serve sshd on vsock through a socket unit of their own, which stops being polled for the rest of 30 s
/// after 50 connections. Every command the daemon runs is a connection, and only this Mac can connect to the port, so the limits
/// are lifted. (The trigger limit goes too: without the poll limit a burst would trip it, and that stops the socket for good.)
const VSOCK_SSH_LIMITS_CONF: &str = "/etc/systemd/system/sshd-vsock.socket.d/10-fluxvm.conf";

fn vsock_ssh_limits_script() -> String {
    format!(
        "f={VSOCK_SSH_LIMITS_CONF}; [ -e $f ] && exit 0; mkdir -p ${{f%/*}} && printf '[Socket]\\nPollLimitIntervalSec=0\\nTriggerLimitIntervalSec=0\\n' > $f && systemctl daemon-reload && systemctl --no-block try-restart sshd-vsock.socket; true"
    )
}

/// Adds what the Apple backend needs from the guest: a service that prints `VELORA-IP <addr>` on the serial
/// console (the host cannot read DHCP leases or ARP on macOS), and an sshd setting that stops OpenSSH's per-source
/// penalties from locking out the host that manages these local VMs.
pub fn with_guest_reporting(mut ci: CloudInitSpec) -> CloudInitSpec {
    ci.write_files.push(CloudInitFile {
        path: "/etc/ssh/sshd_config.d/10-fluxvm.conf".into(),
        content: "# Local, host-only VMs: do not throttle the host that manages them.\nMaxStartups 100:30:200\n".into(),
        permissions: Some("0644".into()),
    });
    ci.bootcmd.push(sshd_penalties_script());
    ci.bootcmd.push(vsock_ssh_limits_script());
    ci.write_files.push(CloudInitFile {
        path: "/usr/local/sbin/fluxvm-report-ip".into(),
        content: concat!(
            "#!/bin/sh\n",
            "# Tells the FluxVM host which address this guest got (printed on the serial console).\n",
            "last=\n",
            "while :; do\n",
            "  ip=$(ip -4 -o addr show scope global 2>/dev/null | awk '{print $4}' | cut -d/ -f1 | head -n1)\n",
            "  if [ -n \"$ip\" ] && [ \"$ip\" != \"$last\" ]; then echo \"VELORA-IP $ip\" > /dev/hvc0 2>/dev/null; last=$ip; fi\n",
            "  sleep 3\n",
            "done\n"
        )
        .into(),
        permissions: Some("0755".into()),
    });
    // A systemd unit, not a one-shot background process: it must come back on every later boot too.
    ci.write_files.push(CloudInitFile {
        path: "/etc/systemd/system/fluxvm-report-ip.service".into(),
        content: "[Unit]\nDescription=Report IP address to the FluxVM host\n[Service]\nExecStart=/usr/local/sbin/fluxvm-report-ip\nRestart=always\n[Install]\nWantedBy=multi-user.target\n".into(),
        permissions: Some("0644".into()),
    });
    // An sshd that started before cloud-init wrote these settings picks them up now.
    ci.runcmd.insert(
        0,
        "systemctl restart ssh || systemctl restart sshd || true".into(),
    );
    ci.runcmd.insert(
        1,
        "systemctl daemon-reload && systemctl enable --now fluxvm-report-ip.service".into(),
    );
    ci
}

/// For `apple.rosetta`: mounts the Mac's Rosetta share, registers it for x86-64 binaries at every boot, and runs
/// `rosettad` (translation caching, `apple.rosetta_cache: "default"`) where the share provides it. A guest whose
/// cloud-init already carries the script (`fluxctl kube up --rosetta`) is left alone.
pub fn with_rosetta_setup(mut ci: CloudInitSpec) -> CloudInitSpec {
    const SCRIPT: &str = "/usr/local/sbin/fluxvm-rosetta";
    if ci.write_files.iter().any(|f| f.path == SCRIPT) {
        return ci;
    }
    let binfmt = r":rosetta:M::\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x02\x00\x3e\x00:\xff\xff\xff\xff\xff\xfe\xfe\x00\xff\xff\xff\xff\xff\xff\xff\xff\xfe\xff\xff\xff:/mnt/rosetta/rosetta:CF";
    ci.write_files.push(CloudInitFile {
        path: SCRIPT.into(),
        content: format!(
            "#!/bin/sh\n# Mounts the Mac's Rosetta share and registers it for x86-64 binaries.\nset -e\n\
             mkdir -p /mnt/rosetta\n\
             mountpoint -q /mnt/rosetta || mount -t virtiofs rosetta /mnt/rosetta\n\
             [ -e /proc/sys/fs/binfmt_misc/register ] || mount -t binfmt_misc binfmt_misc /proc/sys/fs/binfmt_misc\n\
             [ -e /proc/sys/fs/binfmt_misc/rosetta ] || printf '%s' '{binfmt}' > /proc/sys/fs/binfmt_misc/register\n"
        ),
        permissions: Some("0755".into()),
    });
    ci.write_files.push(CloudInitFile {
        path: "/etc/systemd/system/fluxvm-rosetta.service".into(),
        content: format!(
            "[Unit]\nDescription=Rosetta for x86-64 Linux binaries\nAfter=local-fs.target\n[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart={SCRIPT}\n[Install]\nWantedBy=multi-user.target\n"
        ),
        permissions: Some("0644".into()),
    });
    ci.write_files.push(CloudInitFile {
        path: "/etc/systemd/system/fluxvm-rosettad.service".into(),
        content: "[Unit]\nDescription=Rosetta translation cache\nRequires=fluxvm-rosetta.service\nAfter=fluxvm-rosetta.service\nConditionPathExists=/mnt/rosetta/rosettad\n[Service]\nExecStart=/mnt/rosetta/rosettad daemon /var/cache/rosettad\nRestart=on-failure\nRestartSec=5\n[Install]\nWantedBy=multi-user.target\n".into(),
        permissions: Some("0644".into()),
    });
    ci.runcmd.push(
        "systemctl daemon-reload && systemctl enable --now fluxvm-rosetta.service && systemctl enable --now fluxvm-rosettad.service || true".into(),
    );
    ci
}

/// A forwarder from guest `127.0.0.1:<port>` to the same vsock port on the host (CID 2), as a systemd service named `name`.
/// Python, because cloud-init itself needs python3, so every guest that runs these files has it.
fn push_vsock_forwarder(ci: &mut CloudInitSpec, name: &str, description: &str, port: u32) {
    ci.write_files.push(CloudInitFile {
        path: format!("/usr/local/sbin/{name}"),
        content: format!(
            concat!(
                "#!/usr/bin/python3\n",
                "import socket, threading\n",
                "def pump(a, b):\n",
                "    try:\n",
                "        while True:\n",
                "            d = a.recv(65536)\n",
                "            if not d: break\n",
                "            b.sendall(d)\n",
                "    except OSError: pass\n",
                "    finally:\n",
                "        for s in (a, b):\n",
                "            try: s.shutdown(socket.SHUT_RDWR)\n",
                "            except OSError: pass\n",
                "def serve(c):\n",
                "    try:\n",
                "        v = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)\n",
                "        v.connect((2, {port}))\n",
                "    except OSError:\n",
                "        c.close(); return\n",
                "    threading.Thread(target=pump, args=(v, c), daemon=True).start()\n",
                "    pump(c, v)\n",
                "s = socket.socket()\n",
                "s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)\n",
                "s.bind(('127.0.0.1', {port}))\n",
                "s.listen(64)\n",
                "while True:\n",
                "    c, _ = s.accept()\n",
                "    threading.Thread(target=serve, args=(c,), daemon=True).start()\n"
            ),
            port = port
        ),
        permissions: Some("0755".into()),
    });
    ci.write_files.push(CloudInitFile {
        path: format!("/etc/systemd/system/{name}.service"),
        content: format!(
            "[Unit]\nDescription={description}\n[Service]\nExecStart=/usr/local/sbin/{name}\nRestart=always\n[Install]\nWantedBy=multi-user.target\n"
        ),
        permissions: Some("0644".into()),
    });
    ci.runcmd.push(format!(
        "systemctl daemon-reload && systemctl enable --now {name}.service"
    ));
}

/// For a guest with no network card and an `egress_allow` list: a forwarder from `127.0.0.1:3128` to the runner's proxy on the
/// host (vsock CID 2), and the proxy settings that make shells, apt and curl use it. The host decides what gets through.
pub fn with_egress_forwarder(mut ci: CloudInitSpec) -> CloudInitSpec {
    let port = crate::runner::EGRESS_PORT;
    // Applied by the sandbox and again for any machine with `egress_allow`: once is enough.
    if ci
        .write_files
        .iter()
        .any(|f| f.path == "/usr/local/sbin/fluxvm-egress")
    {
        return ci;
    }
    push_vsock_forwarder(
        &mut ci,
        "fluxvm-egress",
        "Forward to the FluxVM host's egress proxy",
        port,
    );
    // It is the only way out, so it starts before the caller's own first-boot commands.
    if let Some(start) = ci.runcmd.pop() {
        ci.runcmd.insert(0, start);
    }
    let url = format!("http://127.0.0.1:{port}");
    ci.write_files.push(CloudInitFile {
        path: "/etc/environment".into(),
        content: format!(
            "http_proxy={url}\nhttps_proxy={url}\nHTTP_PROXY={url}\nHTTPS_PROXY={url}\nno_proxy=localhost,127.0.0.1\nNO_PROXY=localhost,127.0.0.1\n"
        ),
        permissions: Some("0644".into()),
    });
    ci.write_files.push(CloudInitFile {
        path: "/etc/apt/apt.conf.d/90fluxvm-proxy".into(),
        content: format!("Acquire::http::Proxy \"{url}\";\nAcquire::https::Proxy \"{url}\";\n"),
        permissions: Some("0644".into()),
    });
    ci
}

/// For a `self_control` VM: `http://127.0.0.1:7790/mcp` in the guest reaches the host's MCP server for this VM over vsock.
pub fn with_self_control_forwarder(mut ci: CloudInitSpec) -> CloudInitSpec {
    push_vsock_forwarder(
        &mut ci,
        "fluxvm-self",
        "Forward to the FluxVM host's self-control MCP server",
        crate::runner::SELF_CONTROL_PORT,
    );
    ci
}

/// For `apple.host_gpu`: guest `http://127.0.0.1:8080` reaches the host OpenAI-compatible model server over vsock.
pub fn with_host_gpu_forwarder(mut ci: CloudInitSpec) -> CloudInitSpec {
    let port = crate::runner::HOST_INFER_PORT;
    push_vsock_forwarder(
        &mut ci,
        "fluxvm-infer",
        "Forward to the FluxVM host's inference server (Metal/MLX)",
        port,
    );
    let base = format!("http://127.0.0.1:{port}/v1");
    ci.write_files.push(CloudInitFile {
        path: "/etc/profile.d/fluxvm-infer.sh".into(),
        content: format!("export OPENAI_BASE_URL={base}\nexport FLUXVM_INFER_URL={base}\n"),
        permissions: Some("0644".into()),
    });
    // Append so an egress-proxy `/etc/environment` written earlier is preserved.
    ci.runcmd.push(format!(
        "grep -q '^OPENAI_BASE_URL=' /etc/environment 2>/dev/null || printf 'OPENAI_BASE_URL={base}\\nFLUXVM_INFER_URL={base}\\n' >> /etc/environment"
    ));
    ci
}

#[cfg(test)]
mod tests {
    #[test]
    fn rosetta_setup_is_added_once() {
        let ci = super::with_rosetta_setup(Default::default());
        let script = &ci.write_files[0].content;
        assert!(script.contains("mount -t virtiofs rosetta") && script.contains(r"\x7fELF"));
        assert!(
            ci.write_files
                .iter()
                .any(|f| f.content.contains("rosettad daemon"))
        );
        let again = super::with_rosetta_setup(ci.clone());
        assert_eq!(again.write_files.len(), ci.write_files.len());
        assert_eq!(again.runcmd, ci.runcmd);
    }

    use super::*;

    fn host(os: &str, nested: bool) -> crate::host_caps::AppleHostCapabilities {
        crate::host_caps::AppleHostCapabilities {
            os_version: os.into(),
            nested_virtualization: nested,
            ..Default::default()
        }
    }

    #[test]
    fn min_macos_is_in_the_table() {
        let min = |f: &str| {
            CAPABILITIES
                .iter()
                .find(|c| c.feature == f)
                .unwrap()
                .min_macos
        };
        assert_eq!(min("USB controller"), Some(15));
        assert_eq!(min("nested virtualization"), Some(15));
        assert_eq!(min("vmnet custom network"), Some(26));
        assert_eq!(min("custom Virtio device"), Some(27));
        assert_eq!(min("EFI Secure Boot"), Some(27));
        assert_eq!(min("pause / resume"), None);
        assert_eq!(CAPABILITIES[0].required_macos(), RUNNER_MIN_MACOS);
    }

    #[test]
    fn parses_the_macos_major() {
        assert_eq!(macos_major("Version 27.2 (Build 25C56)"), Some(27));
        assert_eq!(macos_major("Version 14.6.1 (Build 23G93)"), Some(14));
        assert_eq!(macos_major("unknown"), None);
    }

    #[test]
    fn refusals_name_the_real_os_requirement() {
        let mk = req;
        let vmnet =
            mk(r#""apple":{"vmnet":{"mode":"shared","subnet":"10.9.0.0","mask":"255.255.255.0"}}"#);
        let sb = mk(r#""secure_boot":true"#);
        let err = validate_request_with_host(&sb, Some(&host("Version 26.1", false)))
            .unwrap_err()
            .to_string();
        assert!(err.contains("macOS 27"), "{err}");
        assert!(validate_request_with_host(&vmnet, None).is_ok());
        assert!(
            validate_request_with_host(&vmnet, Some(&host("Version 26.0 (Build x)", false)))
                .is_ok()
        );
        let err = validate_request_with_host(&vmnet, Some(&host("Version 15.4 (Build x)", false)))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("macOS 26") && err.contains("runs macOS 15"),
            "{err}"
        );

        let xhci = mk(r#""apple":{"usb_controllers":1}"#);
        let err = validate_request_with_host(&xhci, Some(&host("Version 14.7 (Build x)", false)))
            .unwrap_err()
            .to_string();
        assert!(err.contains("macOS 15"), "{err}");
        assert!(validate_request_with_host(&xhci, Some(&host("Version 15.0", false))).is_ok());

        let nested = mk(r#""apple":{"nested_virtualization":true}"#);
        let err = validate_request_with_host(&nested, Some(&host("Version 15.2", false)))
            .unwrap_err()
            .to_string();
        assert!(err.contains("M3"), "{err}");
        assert!(validate_request_with_host(&nested, Some(&host("Version 15.2", true))).is_ok());
        // an unparseable OS string never blocks a request
        assert!(validate_request_with_host(&vmnet, Some(&host("???", false))).is_ok());
    }

    #[test]
    fn tcp_vsock_services_are_loopback_only() {
        for good in ["127.0.0.1:8080", "localhost:11434", "127.0.0.1:1024"] {
            assert!(loopback_tcp_port(good).is_ok(), "{good}");
        }
        for bad in [
            "127.0.0.1:80",
            "127.0.0.1:1023",
            "127.0.0.1:0",
            "127.0.0.1:65536",
            "127.0.0.1:",
            "127.0.0.1",
            "10.0.0.5:8080",
            "0.0.0.0:8080",
            "192.168.64.1:8080",
            "example.com:8080",
            "127.0.0.2:8080",
            "[::1]:8080",
            "127.0.0.1:80a",
            "127.0.0.1.evil.com:8080",
            "",
        ] {
            assert!(loopback_tcp_port(bad).is_err(), "{bad}");
        }
        let svc = |s: &str| {
            req(&format!(
                r#""apple":{{"vsock_services":[{{"port":5100,{s}}}]}}"#
            ))
        };
        assert!(validate_request(&svc(r#""tcp":"127.0.0.1:8080""#)).is_ok());
        assert!(validate_request(&svc(r#""tcp":"10.0.0.2:8080""#)).is_err());
        assert!(validate_request(&svc(r#""tcp":"127.0.0.1:80""#)).is_err());
        // exactly one target kind
        assert!(validate_request(&svc(r#""tcp":"127.0.0.1:8080","socket":"a""#)).is_err());
        assert!(validate_request(&svc(r#""tcp":"127.0.0.1:8080","builtin":"metadata""#)).is_err());
        // reserved guest ports are refused for tcp services like any other
        let reserved = req(r#""apple":{"vsock_services":[{"port":3128,"tcp":"127.0.0.1:8080"}]}"#);
        assert!(validate_request(&reserved).is_err());
        let low = req(r#""apple":{"vsock_services":[{"port":80,"tcp":"127.0.0.1:8080"}]}"#);
        assert!(validate_request(&low).is_err());
    }

    #[test]
    fn vsock_services_are_validated() {
        let ok = r#""apple":{"vsock_services":[{"port":5000,"socket":"metrics"},{"port":5001,"builtin":"metadata"}]}"#;
        assert!(validate_request(&req(ok)).is_ok());
        for bad in [
            r#""apple":{"vsock_services":[{"port":3128,"builtin":"metadata"}]}"#,
            r#""apple":{"vsock_services":[{"port":80,"builtin":"metadata"}]}"#,
            r#""apple":{"vsock_services":[{"port":5000}]}"#,
            r#""apple":{"vsock_services":[{"port":5000,"socket":"../x"}]}"#,
            r#""apple":{"vsock_services":[{"port":5000,"builtin":"shell"}]}"#,
            r#""apple":{"vsock_services":[{"port":5000,"socket":"a","builtin":"metadata"}]}"#,
            r#""apple":{"vsock_services":[{"port":5000,"socket":"a"},{"port":5000,"socket":"b"}]}"#,
        ] {
            assert!(validate_request(&req(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn self_control_is_for_linux_guests_and_installs_the_relay() {
        assert!(validate_request(&req(r#""apple":{"self_control":true}"#)).is_ok());
        assert!(
            validate_request(&req(r#""apple":{"self_control":true,"guest_os":"macos"}"#)).is_err()
        );
        let ci = with_self_control_forwarder(CloudInitSpec::default());
        let relay = ci
            .write_files
            .iter()
            .find(|f| f.path == "/usr/local/sbin/fluxvm-self")
            .unwrap();
        assert!(relay.content.contains("v.connect((2, 7790))"));
        assert!(relay.content.contains("s.bind(('127.0.0.1', 7790))"));
        assert!(
            ci.runcmd
                .iter()
                .any(|c| c.contains("enable --now fluxvm-self.service"))
        );
    }

    #[test]
    fn host_gpu_is_for_linux_guests_and_wires_vsock_plus_relay() {
        assert!(validate_request(&req(r#""apple":{"host_gpu":true}"#)).is_ok());
        assert!(validate_request(&req(r#""apple":{"host_gpu":true,"guest_os":"macos"}"#)).is_err());
        let mut apple = fluxvm_core::model::AppleSpec {
            host_gpu: true,
            ..Default::default()
        };
        wire_host_gpu(&mut apple, 8080).unwrap();
        assert_eq!(apple.vsock_services.len(), 1);
        assert_eq!(apple.vsock_services[0].port, 8080);
        assert_eq!(
            apple.vsock_services[0].tcp.as_deref(),
            Some("127.0.0.1:8080")
        );
        wire_host_gpu(&mut apple, 8080).unwrap();
        assert_eq!(apple.vsock_services.len(), 1);
        let ci = with_host_gpu_forwarder(CloudInitSpec::default());
        assert!(
            ci.write_files
                .iter()
                .any(|f| f.path == "/usr/local/sbin/fluxvm-infer")
        );
        assert!(ci.write_files.iter().any(|f| {
            f.path == "/etc/profile.d/fluxvm-infer.sh"
                && f.content
                    .contains("OPENAI_BASE_URL=http://127.0.0.1:8080/v1")
        }));
    }

    #[test]
    fn egress_needs_no_network_card_and_sane_names() {
        let ok =
            r#""network":{"mode":"none"},"apple":{"egress_allow":["example.com","*.pypi.org"]}"#;
        assert!(validate_request(&req(ok)).is_ok());
        let nat = r#""network":{"mode":"user"},"apple":{"egress_allow":["example.com"]}"#;
        assert!(validate_request(&req(nat)).is_err());
        let bad = r#""network":{"mode":"none"},"apple":{"egress_allow":["a b"]}"#;
        assert!(validate_request(&req(bad)).is_err());
    }

    fn req(extra: &str) -> CreateVmRequest {
        let sep = if extra.is_empty() { "" } else { "," };
        serde_json::from_str(&format!(
            "{{\"name\":\"t\",\"backend\":\"vz\",\"image\":\"/x.raw\"{sep}{extra}}}"
        ))
        .unwrap()
    }

    #[test]
    fn efi_secure_boot_is_accepted_for_linux_efi_guests() {
        assert!(validate_request(&req(r#""secure_boot":true"#)).is_ok());
        let custom = r#""secure_boot":true,"apple":{"efi_secure_boot":{"platform_key":"/pk.der","db":["/db.esl"],"default_signatures":false}}"#;
        assert!(validate_request(&req(custom)).is_ok());
        let mac = r#""secure_boot":true,"apple":{"guest_os":"macos"}"#;
        assert!(validate_request(&req(mac)).is_err());
    }

    #[test]
    fn a_plain_request_is_accepted() {
        assert!(validate_request(&req(r#""vcpus":2,"memory_mib":2048"#)).is_ok());
        assert!(validate_request(&req(r#""network":{"mode":"user"}"#)).is_ok());
        assert!(validate_request(&req(r#""network":{"mode":"none"}"#)).is_ok());
        assert!(
            validate_request(&req(
                r#""network":{"mode":"user","forwards":[{"host_port":2222,"guest_port":22}]}"#
            ))
            .is_ok()
        );
        assert!(
            validate_request(&req(
                r#""shared_folders":[{"host_path":"/tmp","guest_path":"/mnt/src","read_only":true}]"#
            ))
            .is_ok()
        );
    }

    #[test]
    fn apple_parity_defaults_are_safe_and_backwards_compatible() {
        let r = req(r#""apple":{}"#);
        let a = r.apple.expect("apple options");
        assert_eq!(a.display_width, 2560);
        assert_eq!(a.display_height, 1600);
        assert_eq!(a.display_ppi, 220);
        assert!(a.audio_output);
        assert!(!a.microphone);
        assert!(!a.rosetta);
        assert!(!a.nested_virtualization);
        // XHCI is macOS 15+ while the runner still targets macOS 14.
        assert!(!a.usb_controller);
    }

    #[test]
    fn apple_display_limits_are_rejected_at_admission() {
        for json in [
            r#""apple":{"display_width":799}"#,
            r#""apple":{"display_width":5121}"#,
            r#""apple":{"display_height":599}"#,
            r#""apple":{"display_height":2881}"#,
            r#""apple":{"display_ppi":71}"#,
            r#""apple":{"display_ppi":301}"#,
        ] {
            assert!(validate_request(&req(json)).is_err(), "{json}");
        }
        assert!(
            validate_request(&req(
                r#""apple":{"display_width":5120,"display_height":2880,"display_ppi":220}"#
            ))
            .is_ok()
        );
    }

    #[test]
    fn mac_studio_options_default_off() {
        let a = req(r#""apple":{}"#).apple.expect("apple options");
        assert_eq!(a.display_count, 1);
        assert!(!a.clipboard);
        assert!(a.bridge_interface.is_none());
        assert!(!a.asif_overlay);
        assert!(a.provision_username.is_none());
        assert!(!a.provision_auto_login);
        assert!(!a.provision_remote_login);
    }

    #[test]
    fn display_count_is_one_to_eight() {
        for n in [0, 9] {
            let json = format!(r#""apple":{{"guest_os":"macos","display_count":{n}}}"#);
            assert!(validate_request(&req(&json)).is_err(), "{json}");
        }
        for n in [1, 4, 8] {
            let json = format!(r#""apple":{{"guest_os":"macos","display_count":{n}}}"#);
            assert!(validate_request(&req(&json)).is_ok(), "{json}");
        }
    }

    #[test]
    fn clipboard_is_linux_only() {
        let mac = r#""apple":{"guest_os":"macos","clipboard":true}"#;
        let err = validate_request(&req(mac)).expect_err(mac).to_string();
        assert!(err.contains("clipboard"), "{err}");
        assert!(validate_request(&req(r#""apple":{"clipboard":true}"#)).is_ok());
    }

    #[test]
    fn bridge_needs_nat_mode_without_host_forwards() {
        let ok = r#""network":{"mode":"user"},"apple":{"bridge_interface":"en0"}"#;
        assert!(validate_request(&req(ok)).is_ok());
        let empty = r#""network":{"mode":"user"},"apple":{"bridge_interface":""}"#;
        assert!(validate_request(&req(empty)).is_err());
        let none = r#""network":{"mode":"none"},"apple":{"bridge_interface":"en0"}"#;
        assert!(validate_request(&req(none)).is_err());
        let fwd = r#""network":{"mode":"user","forwards":[{"host_port":2222,"guest_port":22}]},"apple":{"bridge_interface":"en0"}"#;
        let err = validate_request(&req(fwd)).expect_err(fwd).to_string();
        assert!(err.contains("bridge"), "{err}");
    }

    #[test]
    fn vmnet_spec_is_validated() {
        let ok = r#""network":{"mode":"user"},"apple":{"vmnet":{"mode":"host-only","subnet":"192.168.105.0","mask":"255.255.255.0","reserved_ip":"192.168.105.10","forwards":[{"host_port":8080,"guest_port":80,"guest_ip":"192.168.105.10"},{"protocol":"udp","host_port":8080,"guest_port":53,"guest_ip":"192.168.105.10"}]}}"#;
        assert!(validate_request(&req(ok)).is_ok());
        let v6 = r#""apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0","ipv6_prefix":"fd00:1::/64","mtu":9000,"external_interface":"en0","disable_nat66":true,"disable_dns_proxy":true}}"#;
        assert!(validate_request(&req(v6)).is_ok());
        for (json, needle) in [
            (
                r#""apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0","ipv6_prefix":"fd00::"}}"#,
                "ipv6_prefix",
            ),
            (
                r#""apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0","mtu":100}}"#,
                "mtu",
            ),
            (
                r#""apple":{"vmnet":{"mode":"host-only","subnet":"10.0.0.0","mask":"255.0.0.0","external_interface":"en0"}}"#,
                "mode shared",
            ),
            (
                r#""apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0","disable_dhcp":true,"reserved_ip":"10.0.0.9"}}"#,
                "needs DHCP",
            ),
            (
                r#""apple":{"bridge_interface":"en0","vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0"}}"#,
                "mutually exclusive",
            ),
            (
                r#""network":{"mode":"none"},"apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0"}}"#,
                "network card",
            ),
            (
                r#""apple":{"vmnet":{"mode":"shared","subnet":"10.0.0","mask":"255.0.0.0"}}"#,
                "IPv4",
            ),
            (
                r#""apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0","forwards":[{"protocol":"sctp","host_port":1,"guest_port":1,"guest_ip":"10.0.0.2"}]}}"#,
                "tcp or udp",
            ),
            (
                r#""apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0","forwards":[{"host_port":9000,"guest_port":1,"guest_ip":"10.0.0.2"},{"host_port":9000,"guest_port":2,"guest_ip":"10.0.0.3"}]}}"#,
                "more than once",
            ),
            (
                r#""network":{"mode":"user","forwards":[{"host_port":2222,"guest_port":22}]},"apple":{"vmnet":{"mode":"shared","subnet":"10.0.0.0","mask":"255.0.0.0"}}"#,
                "apple.vmnet.forwards",
            ),
        ] {
            let err = validate_request(&req(json)).expect_err(json).to_string();
            assert!(err.contains(needle), "{json}: {err}");
        }
    }

    #[test]
    fn guest_agent_needs_a_linux_guest_or_a_macos_guest_with_vsock() {
        let agent = r#""agent":{"enabled":true}"#;
        assert!(validate_request(&req(agent)).is_ok());
        let mac = r#""agent":{"enabled":true},"apple":{"guest_os":"macos"}"#;
        let err = validate_request(&req(mac)).unwrap_err().to_string();
        assert!(err.contains("macos_vsock"), "{err}");
    }

    #[test]
    fn vmnet_admission_rules() {
        let v = |net: &str, extra: &str| {
            format!(
                r#""network":{{"mode":"{net}"}},"apple":{{{extra}"vmnet":{{"mode":"shared","subnet":"192.168.77.0","mask":"255.255.255.0","reserved_ip":"192.168.77.20","forwards":[{{"protocol":"tcp","host_port":2222,"guest_port":22,"guest_ip":"192.168.77.20"}}]}}}}"#
            )
        };
        assert!(validate_request(&req(&v("user", ""))).is_ok());
        assert!(validate_request(&req(&v("none", ""))).is_err());
        assert!(validate_request(&req(&v("user", r#""bridge_interface":"en0","#))).is_err());
        for (from, to) in [
            ("255.255.255.0", "255.0.255.0"),
            ("255.255.255.0", "255.255.255.254"),
            (
                "\"reserved_ip\":\"192.168.77.20\"",
                "\"reserved_ip\":\"10.0.0.1\"",
            ),
            ("\"tcp\"", "\"icmp\""),
            ("\"host_port\":2222", "\"host_port\":0"),
            (
                "\"reserved_ip\"",
                "\"dhcp_start\":\"192.168.77.10\",\"dhcp_end\":\"192.168.77.99\",\"reserved_ip\"",
            ),
            ("192.168.77.0", "not-an-ip"),
        ] {
            let json = v("user", "").replace(from, to);
            assert!(validate_request(&req(&json)).is_err(), "{from} -> {to}");
        }
    }

    #[test]
    fn direct_kernel_boot_is_for_linux_guests() {
        let ok = r#""kernel":"/k/Image","initrd":"/k/initrd","kernel_args":"console=hvc0","apple":{"root_read_only":true,"extra_disks":[{"path":"/d/b.raw","read_only":true}],"tagged_shares":[{"tag":"fluxvm-meta","host_path":"/m","read_only":true}]}"#;
        assert!(validate_request(&req(ok)).is_ok());
        for (json, needle) in [
            (
                r#""kernel":"/k/Image","apple":{"guest_os":"macos"}"#,
                "macOS guests",
            ),
            (r#""kernel":"Image""#, "absolute"),
            (r#""kernel_args":"quiet""#, "need kernel"),
            (
                r#""apple":{"root_read_only":true,"asif_overlay":true}"#,
                "asif_overlay",
            ),
            (r#""apple":{"extra_disks":[{"path":"b.raw"}]}"#, "absolute"),
            (
                r#""apple":{"guest_os":"macos","extra_disks":[{"path":"/b.raw"}]}"#,
                "Linux-guest",
            ),
            (
                r#""apple":{"tagged_shares":[{"tag":"fs0","host_path":"/m"}]}"#,
                "reserved",
            ),
            (
                r#""apple":{"tagged_shares":[{"tag":"a b","host_path":"/m"}]}"#,
                "invalid",
            ),
            (
                r#""apple":{"tagged_shares":[{"tag":"m","host_path":"/m"},{"tag":"m","host_path":"/n"}]}"#,
                "twice",
            ),
            (
                r#""apple":{"tagged_shares":[{"tag":"fluxvm-meta","host_path":"meta"}]}"#,
                "absolute",
            ),
            (r#""apple":{"init_config":{"mode":"boot"}}"#, "kernel"),
            (
                r#""kernel":"/k","apple":{"init_config":{},"tagged_shares":[{"tag":"fluxvm-meta","host_path":"/m"}]}"#,
                "reserved",
            ),
        ] {
            let err = validate_request(&req(json)).expect_err(json).to_string();
            assert!(err.contains(needle), "{json}: {err}");
        }
    }

    #[test]
    fn vmnet_and_bridged_are_refused_when_the_runner_lacks_the_networking_entitlement() {
        use crate::host_caps::AppleHostCapabilities;
        let host = |ent: Option<bool>| AppleHostCapabilities {
            os_version: "Version 27.2 (Build 26X1)".into(),
            vm_networking_entitlement: ent,
            ..Default::default()
        };
        let vmnet = r#""apple":{"vmnet":{"mode":"shared","subnet":"192.168.105.0","mask":"255.255.255.0"}}"#;
        let bridged = r#""apple":{"bridge_interface":"en0"}"#;
        for json in [vmnet, bridged] {
            let r = req(json);
            let err = validate_request_with_host(&r, Some(&host(Some(false))))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("com.apple.vm.networking") && err.contains("apple.usernet"),
                "{err}"
            );
            // A runner that has it, or one too old to say, is not second-guessed.
            assert!(
                validate_request_with_host(&r, Some(&host(Some(true)))).is_ok(),
                "{json}"
            );
            assert!(
                validate_request_with_host(&r, Some(&host(None))).is_ok(),
                "{json}"
            );
        }
        // Guests that use neither are unaffected.
        let plain = req("");
        assert!(validate_request_with_host(&plain, Some(&host(Some(false)))).is_ok());
    }

    #[test]
    fn macos_vsock_is_for_macos_guests_only() {
        let mac = r#""apple":{"guest_os":"macos","macos_vsock":true}"#;
        assert!(validate_request(&req(mac)).is_ok());
        let linux = r#""apple":{"macos_vsock":true}"#;
        let err = validate_request(&req(linux)).unwrap_err().to_string();
        assert!(err.contains("macos_vsock"), "{err}");
    }

    #[test]
    fn capability_report_explains_what_this_mac_cannot_do() {
        use crate::host_caps::AppleHostCapabilities;
        let host =
            |os: &str, nested: bool, ent: Option<bool>, rosetta: &str| AppleHostCapabilities {
                os_version: os.into(),
                nested_virtualization: nested,
                vm_networking_entitlement: ent,
                rosetta: rosetta.into(),
                ..Default::default()
            };
        let by = |rep: &[CapabilityStatus], f: &str| -> CapabilityStatus {
            rep.iter().find(|c| c.feature == f).unwrap().clone()
        };
        // Not probed: nothing is claimed either way.
        let unknown = capability_report(None);
        assert!(
            unknown
                .iter()
                .filter(|c| c.supported)
                .all(|c| c.available_here.is_none())
        );
        // Unsupported rows are never available, with the table's own reason.
        let tap = by(&unknown, "tap / macvtap / netns / eBPF networking");
        assert_eq!(tap.available_here, Some(false));
        assert!(tap.reason.as_deref().unwrap().contains("Linux kernel"));

        let old = capability_report(Some(&host(
            "Version 15.1 (Build x)",
            false,
            Some(false),
            "not-installed",
        )));
        let vmnet = by(&old, "vmnet custom network");
        assert_eq!(vmnet.available_here, Some(false));
        assert!(
            vmnet.reason.unwrap().contains("macOS 26"),
            "macOS version is reported first"
        );
        let nested = by(&old, "nested virtualization");
        assert!(nested.reason.unwrap().contains("M3"));
        assert!(
            by(&old, "Linux Rosetta")
                .reason
                .unwrap()
                .contains("not installed")
        );
        assert_eq!(by(&old, "vcpus").available_here, Some(true));

        // New enough macOS, but the runner lacks the networking entitlement.
        let m27 = capability_report(Some(&host(
            "Version 27.2 (Build y)",
            true,
            Some(false),
            "installed",
        )));
        let vmnet = by(&m27, "vmnet custom network");
        assert_eq!(vmnet.available_here, Some(false));
        assert!(vmnet.reason.unwrap().contains("com.apple.vm.networking"));
        assert_eq!(by(&m27, "bridged networking").available_here, Some(false));
        assert_eq!(by(&m27, "usernet gateway").available_here, Some(true));
        assert_eq!(by(&m27, "nested virtualization").available_here, Some(true));
        assert_eq!(by(&m27, "Linux Rosetta").available_here, Some(true));
        // An older runner that does not report the entitlement is not second-guessed.
        let unk = capability_report(Some(&host(
            "Version 27.2 (Build y)",
            true,
            None,
            "installed",
        )));
        assert_eq!(by(&unk, "vmnet custom network").available_here, Some(true));
    }

    #[test]
    fn nat_mtu_admission() {
        assert!(validate_request(&req(r#""apple":{"nat_mtu":1400}"#)).is_ok());
        for (json, needle) in [
            (r#""apple":{"nat_mtu":1501}"#, "576..=1500"),
            (r#""apple":{"nat_mtu":500}"#, "576..=1500"),
            (
                r#""apple":{"nat_mtu":1400,"guest_os":"macos"}"#,
                "Linux guest",
            ),
            (r#""apple":{"nat_mtu":1400,"usernet":{}}"#, "usernet.mtu"),
        ] {
            let err = validate_request(&req(json)).expect_err(json).to_string();
            assert!(err.contains(needle), "{json}: {err}");
        }
    }

    #[test]
    fn a_macos_guest_may_enable_the_agent_only_with_macos_vsock() {
        // The agent is reached over the experimental vsock device; without it nothing could answer.
        let without = r#""apple":{"guest_os":"macos"},"agent":{"enabled":true}"#;
        let err = validate_request(&req(without)).unwrap_err().to_string();
        assert!(err.contains("macos_vsock"), "{err}");
        let with = r#""apple":{"guest_os":"macos","macos_vsock":true},"agent":{"enabled":true}"#;
        assert!(validate_request(&req(with)).is_ok());
        // Linux guests are unaffected.
        assert!(validate_request(&req(r#""agent":{"enabled":true}"#)).is_ok());
    }

    #[test]
    fn macos_vsock_is_listed_as_experimental() {
        let c = CAPABILITIES
            .iter()
            .find(|c| c.feature.contains("macos_vsock"))
            .expect("capability row");
        assert!(c.note.contains("EXPERIMENTAL") && c.note.contains("Verified on"));
    }

    #[test]
    fn custom_virtio_is_linux_only() {
        assert!(validate_request(&req(r#""apple":{"custom_virtio":true}"#)).is_ok());
        let mac = r#""apple":{"guest_os":"macos","custom_virtio":true}"#;
        assert!(validate_request(&req(mac)).is_err());
    }

    #[test]
    fn provisioning_needs_name_user_and_password_file_on_macos() {
        let full = r#""apple":{"guest_os":"macos","provision_full_name":"Flux","provision_username":"flux","provision_password_file":"/tmp/pw","provision_remote_login":true}"#;
        assert!(validate_request(&req(full)).is_ok());
        for json in [
            r#""apple":{"guest_os":"macos","provision_username":"flux","provision_password_file":"/tmp/pw"}"#,
            r#""apple":{"guest_os":"macos","provision_full_name":"Flux","provision_password_file":"/tmp/pw"}"#,
            r#""apple":{"guest_os":"macos","provision_full_name":"Flux","provision_username":"flux"}"#,
            r#""apple":{"guest_os":"macos","provision_remote_login":true}"#,
        ] {
            assert!(validate_request(&req(json)).is_err(), "{json}");
        }
        let linux = r#""apple":{"provision_full_name":"Flux","provision_username":"flux","provision_password_file":"/tmp/pw"}"#;
        let err = validate_request(&req(linux)).expect_err(linux).to_string();
        assert!(err.contains("macOS guests only"), "{err}");
    }

    #[test]
    fn macos_guests_reject_linux_only_rosetta_and_nested_virtualization() {
        for key in ["rosetta", "nested_virtualization"] {
            let json = format!(r#""apple":{{"guest_os":"macos","{key}":true}}"#);
            let err = validate_request(&req(&json)).expect_err(&json).to_string();
            assert!(err.contains("Linux-guest"), "{err}");
        }
    }

    #[test]
    fn one_port_may_be_forwarded_to_the_host_and_to_other_guests() {
        let both = r#""network":{"mode":"user","forwards":[{"host_port":5000,"guest_port":5000},{"host_port":5000,"guest_port":5000,"guests":true}]}"#;
        assert!(validate_request(&req(both)).is_ok());
        let twice = r#""network":{"mode":"user","forwards":[{"host_port":5000,"guest_port":5000,"guests":true},{"host_port":5000,"guest_port":6000,"guests":true}]}"#;
        assert!(validate_request(&req(twice)).is_err());
    }

    #[test]
    fn linux_only_features_are_rejected_with_a_reason() {
        for (json, needle) in [
            (r#""network":{"mode":"tap"}"#, "tap"),
            (
                r#""network":{"mode":"user","forwards":[{"host_port":2222,"guest_port":53,"protocol":"udp"}]}"#,
                "UDP port forwards",
            ),
            (
                r#""network":{"mode":"user","forwards":[{"host_port":80,"guest_port":80}]}"#,
                "below 1024",
            ),
            (
                r#""network":{"mode":"user","forwards":[{"host_port":2222,"guest_port":22},{"host_port":2222,"guest_port":23}]}"#,
                "more than once",
            ),
            (
                r#""shared_folders":[{"host_path":"/nonexistent-fluxvm-dir","guest_path":"/mnt/x"}]"#,
                "not an existing directory",
            ),
            (
                r#""shared_folders":[{"host_path":"/tmp","guest_path":"mnt"}]"#,
                "absolute",
            ),
            (r#""hugepages":true"#, "hugepages"),
            (r#""numa_node":1"#, "NUMA"),
            (r#""tpm":true"#, "TPM"),
            (r#""secure_boot":true,"kernel":"/boot/Image""#, "EFI boot"),
            (
                r#""apple":{"efi_secure_boot":{"db":["/k.der"]}}"#,
                "needs secure_boot",
            ),
            (
                r#""secure_boot":true,"apple":{"efi_secure_boot":{"db":["k.der"]}}"#,
                "absolute",
            ),
            (r#""apple":{"recovery":true}"#, "macOS guests"),
            (
                r#""apple":{"rosetta_cache":"default"}"#,
                "needs apple.rosetta",
            ),
            (r#""initrd":"/boot/initrd""#, "need kernel"),
            (r#""vfio_devices":["0000:01:00.0"]"#, "VFIO"),
            (r#""memory_mib":128"#, "512 MiB"),
        ] {
            let err = validate_request(&req(json)).expect_err(json).to_string();
            assert!(err.contains(needle), "{json}: {err}");
        }
    }

    #[test]
    fn the_matrix_names_what_is_and_is_not_supported() {
        assert!(
            CAPABILITIES
                .iter()
                .any(|c| c.supported && c.feature.contains("pause"))
        );
        assert!(
            CAPABILITIES
                .iter()
                .any(|c| !c.supported && c.feature.contains("tap"))
        );
        assert!(
            CAPABILITIES
                .iter()
                .any(|c| !c.supported && c.feature.contains("GPU"))
        );
    }

    #[test]
    fn shared_folders_get_a_persistent_fstab_mount() {
        let share = |p: &str, ro| SharedFolder {
            host_path: "/tmp".into(),
            guest_path: p.into(),
            read_only: ro,
        };
        let ci = with_shared_folder_mounts(
            CloudInitSpec::default(),
            &[share("/mnt/a", false), share("/mnt/b", true)],
        );
        let all = ci.runcmd.join("\n");
        assert!(all.contains("fs0 /mnt/a virtiofs defaults,nofail"));
        assert!(all.contains("fs1 /mnt/b virtiofs ro,nofail"));
        assert!(all.contains("mount /mnt/b"));
    }

    #[test]
    fn guest_reporting_adds_a_persistent_service_and_ssh_settings() {
        let ci = with_guest_reporting(CloudInitSpec::default());
        assert!(
            ci.write_files
                .iter()
                .any(|f| f.path.ends_with("fluxvm-report-ip.service"))
        );
        assert!(
            ci.write_files
                .iter()
                .any(|f| f.path.ends_with("fluxvm-report-ip") && f.content.contains("VELORA-IP"))
        );
        assert!(
            ci.write_files
                .iter()
                .any(|f| f.content.contains("MaxStartups"))
        );
        assert!(
            ci.runcmd
                .iter()
                .any(|c| c.contains("systemctl enable --now fluxvm-report-ip.service"))
        );
    }

    /// An sshd older than 9.8 rejects `PerSourcePenalties` and does not start, so no file may name it before the guest's
    /// sshd has accepted it, and that must be settled early in the boot, not at its end.
    #[test]
    fn guest_reporting_never_gives_an_older_sshd_an_option_it_rejects() {
        let ci = with_guest_reporting(CloudInitSpec::default());
        assert!(
            !ci.write_files
                .iter()
                .any(|f| f.content.contains("PerSourcePenalties"))
        );
        assert_eq!(ci.bootcmd.len(), 2);
        assert!(ci.runcmd[0].starts_with("systemctl restart ssh"));
    }

    /// The boot script, run by a real `sh` with a stand-in `systemctl`.
    #[cfg(unix)]
    #[test]
    fn the_vsock_socket_limits_are_lifted_once() {
        let d = tempfile::tempdir().unwrap();
        let conf = d.path().join("sshd-vsock.socket.d/10-fluxvm.conf");
        let calls = d.path().join("calls");
        let script = vsock_ssh_limits_script()
            .replace(VSOCK_SSH_LIMITS_CONF, &conf.display().to_string())
            .replace("systemctl", &format!("echo >> {}", calls.display()));
        for _ in 0..2 {
            let ok = std::process::Command::new("sh")
                .args(["-c", &script])
                .status()
                .unwrap()
                .success();
            assert!(ok);
        }
        assert_eq!(
            std::fs::read_to_string(&conf).unwrap(),
            "[Socket]\nPollLimitIntervalSec=0\nTriggerLimitIntervalSec=0\n"
        );
        assert_eq!(
            std::fs::read_to_string(&calls).unwrap(),
            "daemon-reload\n--no-block try-restart sshd-vsock.socket\n"
        );
    }

    /// The boot script, run by a real `sh` against a stand-in for each kind of sshd.
    #[cfg(unix)]
    #[test]
    fn the_penalties_file_exists_only_for_an_sshd_that_accepts_the_option() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let conf = d.path().join("sshd_config.d/11-fluxvm-penalties.conf");
        let sshd = d.path().join("sshd");
        let run = |says: &str| {
            std::fs::write(&sshd, format!("#!/bin/sh\necho '{says}' >&2\nexit 1\n")).unwrap();
            std::fs::set_permissions(&sshd, std::fs::Permissions::from_mode(0o755)).unwrap();
            let script = sshd_penalties_script()
                .replace("/usr/sbin/sshd", &sshd.display().to_string())
                .replace(SSHD_PENALTIES_CONF, &conf.display().to_string());
            let ok = std::process::Command::new("sh")
                .args(["-c", &script])
                .status()
                .unwrap()
                .success();
            assert!(ok);
        };
        // 9.8 and later, before cloud-init has made host keys.
        run("sshd: no hostkeys available -- exiting.");
        assert_eq!(
            std::fs::read_to_string(&conf).unwrap(),
            "PerSourcePenalties no\n"
        );
        // 9.6 (Ubuntu 24.04): also removes a file left by a newer sshd.
        run("command-line: line 0: Bad configuration option: PerSourcePenalties");
        assert!(!conf.exists());
    }

    #[test]
    fn extra_disks_take_only_what_their_kind_uses() {
        let ok = [
            r#"{"path":"/d/a.raw","caching":"uncached","sync":"fsync","controller":"nvme"}"#,
            r#"{"name":"data","kind":"block","path":"/dev/disk4","sync":"none","controller":"usb"}"#,
            r#"{"kind":"nbd","url":"nbd://10.0.0.5:10809/vol","read_only":true}"#,
            r#"{"kind":"nbd","url":"nbd+unix:///vol?socket=/tmp/nbd.sock"}"#,
            r#"{"path":"/d/a.raw","block_device_id":"data-01"}"#,
        ];
        for d in ok {
            let r = req(&format!(r#""apple":{{"extra_disks":[{d}]}}"#));
            validate_request(&r).unwrap_or_else(|e| panic!("{d}: {e:#}"));
        }
        for (d, needle) in [
            (r#"{"path":"a.raw"}"#, "absolute"),
            (r#"{"kind":"block","path":"/tmp/x"}"#, "device"),
            (
                r#"{"kind":"block","path":"/dev/disk4","caching":"cached"}"#,
                "caching",
            ),
            (
                r#"{"kind":"block","path":"/dev/disk4","sync":"fsync"}"#,
                "fsync",
            ),
            (r#"{"kind":"nbd","url":"http://x/y"}"#, "nbd://"),
            (
                r#"{"kind":"nbd","url":"nbd://x/y","path":"/d/a.raw"}"#,
                "not path",
            ),
            (r#"{"path":"/d/a.raw","url":"nbd://x/y"}"#, "nbd disks"),
            (r#"{"name":"root","path":"/d/a.raw"}"#, "root"),
            (r#"{"name":"Big Disk","path":"/d/a.raw"}"#, "a-z"),
            (
                r#"{"path":"/d/a.raw","controller":"nvme","block_device_id":"x"}"#,
                "virtio controller",
            ),
            (
                r#"{"path":"/d/a.raw","block_device_id":"this-serial-is-way-too-long"}"#,
                "1-20",
            ),
        ] {
            let r = req(&format!(r#""apple":{{"extra_disks":[{d}]}}"#));
            let err = format!("{:#}", validate_request(&r).expect_err(d));
            assert!(err.contains(needle), "{d}: {err}");
        }
        let twice =
            req(r#""apple":{"extra_disks":[{"path":"/a.raw"},{"name":"disk0","path":"/b.raw"}]}"#);
        assert!(format!("{:#}", validate_request(&twice).unwrap_err()).contains("twice"));
    }

    #[test]
    fn console_ports_are_named_and_linux_only() {
        assert!(validate_request(&req(r#""apple":{"console_ports":["agent","log.v1"]}"#)).is_ok());
        for (json, needle) in [
            (r#""apple":{"console_ports":["Agent"]}"#, "a-z"),
            (r#""apple":{"console_ports":["../x"]}"#, "a-z"),
            (r#""apple":{"console_ports":[".x"]}"#, "a-z"),
            (r#""apple":{"console_ports":["a","a"]}"#, "twice"),
            (
                r#""apple":{"console_ports":["a","b","c","d","e","f","g","h","i"]}"#,
                "at most",
            ),
            (
                r#""apple":{"guest_os":"macos","console_ports":["a"]}"#,
                "Linux",
            ),
        ] {
            let err = format!("{:#}", validate_request(&req(json)).expect_err(json));
            assert!(err.contains(needle), "{json}: {err}");
        }
    }

    #[test]
    fn overlay_disks_are_validated() {
        use fluxvm_core::model::{AppleDisk, AppleDiskKind};
        let ok = AppleDisk {
            path: "/data/base.raw".into(),
            overlay: Some("/data/vm1.ovl".into()),
            kind: AppleDiskKind::Overlay,
            iops: Some(500),
            bps: Some(10 << 20),
            read_only: false,
            ..Default::default()
        };
        validate_disk(&ok).unwrap();
        let bad = |f: &dyn Fn(&mut AppleDisk)| {
            let mut d = ok.clone();
            f(&mut d);
            assert!(validate_disk(&d).is_err(), "{d:?}");
        };
        bad(&|d| d.overlay = None);
        bad(&|d| d.overlay = Some("rel.ovl".into()));
        bad(&|d| d.path = "base.raw".into());
        bad(&|d| d.overlay = Some(d.path.clone()));
        bad(&|d| d.iops = Some(0));
        bad(&|d| d.bps = Some(0));
        bad(&|d| d.url = Some("nbd://127.0.0.1:1/x".into()));
        bad(&|d| d.overlay = Some("/data/a,b.ovl".into()));
        bad(&|d| d.caching = fluxvm_core::model::AppleDiskCaching::Cached);
        // The overlay fields belong to overlay disks only.
        let mut img = AppleDisk {
            path: "/data/x.raw".into(),
            ..Default::default()
        };
        validate_disk(&img).unwrap();
        img.iops = Some(1);
        assert!(validate_disk(&img).is_err());
    }
}
