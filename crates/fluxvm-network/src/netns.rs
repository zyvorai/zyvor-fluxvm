// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Per-VM network namespaces: real isolation (separate routing table,
//! nftables, interface list — not just a shared L2 segment like the
//! tap-on-a-shared-bridge mode), built from a veth pair (host <-> namespace)
//! NATed to the host's own connectivity, plus a small internal bridge
//! inside the namespace joining the veth's namespace end to the VM's own
//! tap device. A per-namespace `dnsmasq` DHCP server on that bridge hands
//! the guest a real, usable address -- see `guest_ip_from_lease`.
//!
//! Topology (host on the left, the VM's namespace on the right):
//!
//! ```text
//!   host default netns                    │  VM's netns
//!                                          │
//!   <vethh> 169.254.X.1/28  <───veth pair───>  <vethn> ── <br> ── <tap> ── VM
//!        │                                │       169.254.X.2/28 on <br>
//!   nftables MASQUERADE                   │       dnsmasq DHCP serves
//!   (POSTROUTING -s 169.254.X.0/28)       │       169.254.X.3-.14 on <br>
//!                                         │       default route via 169.254.X.1
//! ```
//!
//! Subnet blocks are allocated from `state_dir/ipam.json` (4096 /28 slots in
//! 169.254.0.0/16) rather than derived from the VM UUID hash.

use crate::{dataplane, ipam::IpamStore};
use anyhow::{Context, Result, bail};
use fluxvm_core::process::run_checked;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::process::Child;
use uuid::Uuid;

/// How long dnsmasq gets to report that it finished starting.
const DNSMASQ_START_TIMEOUT: Duration = Duration::from_secs(10);
/// The last line of dnsmasq's startup that cannot be followed by a fatal
/// configuration error: it has bound its sockets, opened the lease file, set
/// up the resolv.conf watch and dropped privileges.
const DNSMASQ_STARTED: &str = "dnsmasq: started, version";

pub struct NetnsHandle {
    pub netns: String,
    pub tap_name: String,
    pub dhcp_leasefile: PathBuf,
    /// The guest's reserved address (bare IP, e.g. "169.254.12.35") --
    /// always base+3 of the /28, pinned to the guest's MAC via dnsmasq's
    /// `--dhcp-host`, so it's known and stable from the moment the
    /// namespace is created rather than only after the guest actually
    /// completes a DHCP handshake.
    pub guest_ip: String,
    /// `guest_ip` with the /28 prefix, e.g. "169.254.12.35/28" -- what a
    /// static (non-DHCP) guest network-config needs.
    pub guest_cidr: String,
    /// The namespace's gateway address (base+1) -- what a static guest
    /// network-config's route needs.
    pub gateway: String,
}

fn short_id(id: Uuid) -> String {
    id.simple().to_string()[..8].to_string()
}

/// Host-visible side of this VM's namespace veth pair. Public so the
/// dataplane can attach TC/eBPF without persisting another piece of state.
pub fn host_veth_name(id: Uuid) -> String {
    format!("vh{}", short_id(id))
}

fn nft_table_name(short: &str) -> String {
    format!("fluxvm_netns_{short}")
}

fn subnet_from_octets(third: u8, base: u8) -> String {
    format!("169.254.{third}.{base}/28")
}

/// Where this namespace's dnsmasq state (lease file, log, pidfile) lives --
/// public so callers can derive the lease file path from just a namespace
/// name (e.g. `VmRecord.netns`) without needing to separately persist it.
pub fn dhcp_dir(netns: &str) -> PathBuf {
    // Under /run/fluxvm, not a new top-level /run dir: that's the one
    // path this crate can already write to under fluxvm.service's
    // ProtectSystem=strict + ReadWritePaths hardening (see the service
    // unit) -- a sibling /run/fluxvm-netns-dhcp would need its own
    // ReadWritePaths entry for no real benefit.
    PathBuf::from("/run/fluxvm/netns-dhcp").join(netns)
}

/// Path to this namespace's DHCP lease file — see [`guest_ip_from_lease`].
pub fn leasefile_path(netns: &str) -> PathBuf {
    dhcp_dir(netns).join("leases")
}

const RESOLV_CONF: &str = "/etc/resolv.conf";
/// Upstream resolvers every namespace's dnsmasq is given.
const FALLBACK_DNS: [&str; 2] = ["1.1.1.1", "8.8.8.8"];

/// dnsmasq's command line for one namespace. `--server=` pins
/// [`FALLBACK_DNS`]; when the host's resolv.conf can be read dnsmasq also
/// forwards to the resolvers listed there. When it cannot (a dangling
/// symlink, typically) `--no-resolv` is required: dnsmasq otherwise exits at
/// startup if the link's target directory is missing, and DHCP does not
/// depend on that file.
fn dnsmasq_args(
    bridge: &str,
    mac: &str,
    guest_ip: &str,
    range_end: &str,
    leasefile: &Path,
    use_resolv_conf: bool,
) -> Vec<String> {
    let mut args = vec![
        // Without this dnsmasq also reads the host's /etc/dnsmasq.conf, which
        // configures the host's own server: its `interface=`, `port=` or
        // `dhcp-range=` lines break or change this namespace's.
        "--conf-file=/dev/null".into(),
        "--no-daemon".into(),
        format!("--interface={bridge}"),
        "--bind-interfaces".into(),
        "--except-interface=lo".into(),
        format!("--dhcp-range={guest_ip},{range_end},1h"),
        // Pins this MAC to guest_ip specifically, rather than "whichever
        // free address it asks for first" -- makes the address
        // deterministic and known (see NetnsHandle.guest_ip) from the
        // moment the namespace exists, not only after the guest actually
        // completes a DHCP handshake.
        format!("--dhcp-host={mac},{guest_ip}"),
        format!("--dhcp-leasefile={}", leasefile.display()),
    ];
    args.extend(FALLBACK_DNS.iter().map(|ip| format!("--server={ip}")));
    if !use_resolv_conf {
        args.push("--no-resolv".into());
    }
    args
}

/// Waits until the dnsmasq just spawned reports that it is serving. A guest
/// address must not be handed out on the strength of a successful `spawn`
/// alone: dnsmasq exits after it when its configuration or environment is
/// bad. On `Err` the process is no longer running and the message carries
/// what it wrote to `log`.
async fn wait_for_dnsmasq(child: &mut Child, log: &Path, timeout: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let started = fs::read_to_string(log).is_ok_and(|text| text.contains(DNSMASQ_STARTED));
        if started {
            // Catch an exit that follows straight on the message.
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if let Some(status) = child.try_wait().context("checking on dnsmasq")? {
            let said = log_tail(log);
            // `ip netns exec` reports a missing or unrunnable binary this way.
            let hint = if said.contains("exec of \"dnsmasq\" failed") {
                " (is dnsmasq installed? e.g. apt install dnsmasq-base)"
            } else {
                ""
            };
            bail!("dnsmasq DHCP server exited during startup ({status}): {said}{hint}");
        }
        if started {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = child.kill().await;
            bail!(
                "dnsmasq DHCP server did not finish starting within {timeout:?}: {}",
                log_tail(log)
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The last few lines of a helper's log, on one line, for an error message
/// (the log itself is removed when the namespace is torn down).
fn log_tail(log: &Path) -> String {
    let text = fs::read_to_string(log).unwrap_or_default();
    let mut lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .rev()
        .take(5)
        .collect();
    if lines.is_empty() {
        return "it wrote no output".into();
    }
    lines.reverse();
    lines.join("; ")
}

/// Stops the dnsmasq whose pid is recorded in `dir`'s pidfile, if that pid is still it.
///
/// Both `cleanup` and `prepare` need this. `prepare` runs again for a VM that already has a namespace
/// (a fork child is prepared once to name its tap and again when it is restored from the snapshot):
/// deleting the old namespace handle does not stop the dnsmasq inside it, and the new one overwrites
/// the pidfile, so without this the first server is orphaned with nothing left that records its pid.
async fn stop_dnsmasq(dir: &Path) {
    if let Ok(pid_str) = std::fs::read_to_string(dir.join("dnsmasq.pid"))
        && let Ok(pid) = pid_str.trim().parse::<u32>()
        // Its lease file is on its command line; a reused pid does not have it.
        && fluxvm_core::process::process_alive_matching(pid, &[format!("{}/", dir.display())]).await
    {
        let _ = fluxvm_core::process::terminate_pid(pid).await;
    }
}

/// A stable, locally administered unicast MAC for the namespace bridge, derived from the VM id. It is never the
/// guest's MAC, whose derived form is `02:` plus the same id bytes (the scheduler's `assign_bridge_mac`), so this
/// one has its own prefix. A bridge whose own address equals the source address of a frame arriving on a port drops
/// that frame ("received packet on <port> with own address as source address"), so a bridge pinned to the guest's
/// MAC silences the guest completely. It is also not left to the lowest port, which made it vary from sandbox to
/// sandbox.
pub fn bridge_mac(id: Uuid) -> String {
    let b = id.as_bytes();
    format!(
        "0a:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        b[0], b[1], b[2], b[3], b[4]
    )
}

/// A stable, locally administered unicast MAC for the tap device, derived from the VM id and different from both
/// the guest's and the bridge's. A port whose address equals the guest's gets a permanent (local) forwarding entry
/// in the bridge, so every frame addressed straight to the guest (a host service's TCP reply arrives that way, over
/// the host veth's on-link route) is handed to the namespace instead of out the tap and the guest never sees it.
/// The guest keeps its own MAC; DHCP and ARP see that one.
fn tap_mac(id: Uuid) -> String {
    let b = id.as_bytes();
    format!(
        "06:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        b[0], b[1], b[2], b[3], b[4]
    )
}

/// `ip` arguments (after `netns exec <ns> ip`) that pin the bridge's MAC.
fn bridge_mac_args(bridge: &str, mac: &str) -> Vec<String> {
    ["link", "set", "dev", bridge, "address", mac]
        .into_iter()
        .map(String::from)
        .collect()
}

/// Creates the namespace, veth pair, internal bridge, and tap device
/// described in the module doc, and wires up NAT so the VM can reach
/// outbound. Best-effort torn down (via `cleanup`) if any step fails partway
/// through.
pub async fn prepare(state_dir: &Path, id: Uuid, mac: Option<&str>) -> Result<NetnsHandle> {
    // A known MAC is what lets the guest's address be pinned (dnsmasq
    // --dhcp-host) and therefore known deterministically -- without one
    // there's nothing to reserve the address against.
    let mac = mac.context("netns networking requires an explicit MAC address")?;
    let short = short_id(id);
    let netns = format!("eph-{short}");
    let veth_host = host_veth_name(id);
    let veth_ns = format!("vn{short}");
    let bridge = format!("br{short}");
    let tap = format!("tap{short}");
    let state_dir_buf = state_dir.to_path_buf();
    let state_dir_ipam = state_dir_buf.clone();
    let (third, base) =
        tokio::task::spawn_blocking(move || IpamStore::load(&state_dir_ipam).allocate(id))
            .await
            .context("ipam allocate worker panicked")??;
    let host_ip = format!("169.254.{third}.{}/28", base + 1);
    let ns_ip = format!("169.254.{third}.{}/28", base + 2);
    let ns_subnet = subnet_from_octets(third, base);
    let gateway = format!("169.254.{third}.{}", base + 1);
    let guest_ip = format!("169.254.{third}.{}", base + 3);
    let guest_cidr = format!("{guest_ip}/28");
    let dhcp_range_end = format!("169.254.{third}.{}", base + 14);
    let dhcp_dir = dhcp_dir(&netns);
    let dhcp_leasefile = dhcp_dir.join("leases");
    let nft_table = nft_table_name(&short);

    let result: Result<()> = async {
        // Clear leftover handles from a prior crash / dead named-netns bind so
        // IPAM-backed addresses cannot collide with orphan host veths.
        stop_dnsmasq(&dhcp_dir).await;
        let _ = run_checked("ip", &["link".into(), "delete".into(), veth_host.clone()]).await;
        let _ = run_checked("ip", &["netns".into(), "del".into(), netns.clone()]).await;
        run_checked("ip", &["netns".into(), "add".into(), netns.clone()])
            .await
            .context("creating network namespace")?;
        run_checked(
            "ip",
            &[
                "link".into(),
                "add".into(),
                veth_host.clone(),
                "type".into(),
                "veth".into(),
                "peer".into(),
                "name".into(),
                veth_ns.clone(),
            ],
        )
        .await
        .context("creating veth pair")?;
        run_checked(
            "ip",
            &[
                "link".into(),
                "set".into(),
                veth_ns.clone(),
                "netns".into(),
                netns.clone(),
            ],
        )
        .await
        .context("moving veth namespace-end into the namespace")?;
        run_checked(
            "ip",
            &[
                "addr".into(),
                "add".into(),
                host_ip,
                "dev".into(),
                veth_host.clone(),
            ],
        )
        .await
        .context("assigning host-end veth address")?;
        run_checked(
            "ip",
            &["link".into(), "set".into(), veth_host.clone(), "up".into()],
        )
        .await
        .context("bringing up host-end veth")?;

        // Everything from here on runs inside the namespace via `ip netns
        // exec <ns> ip ...` — note the second `ip`: `ip netns exec` runs an
        // arbitrary command line inside the namespace, it doesn't assume
        // that command is `ip` itself, so the program name has to be
        // supplied again as part of the wrapped args.
        let in_ns = |args: Vec<String>| {
            let mut full = vec![
                "netns".to_string(),
                "exec".to_string(),
                netns.clone(),
                "ip".to_string(),
            ];
            full.extend(args);
            full
        };
        run_checked(
            "ip",
            &in_ns(vec!["link".into(), "set".into(), "lo".into(), "up".into()]),
        )
        .await
        .context("bringing up loopback in namespace")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "link".into(),
                "add".into(),
                bridge.clone(),
                "type".into(),
                "bridge".into(),
            ]),
        )
        .await
        .context("creating internal bridge in namespace")?;
        // Pin the bridge's own MAC to one derived from the VM id (never the guest's, see `bridge_mac`), so the
        // address the namespace answers ARP with does not depend on which port happens to have the lowest MAC.
        run_checked("ip", &in_ns(bridge_mac_args(&bridge, &bridge_mac(id))))
            .await
            .context("pinning the internal bridge MAC")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "link".into(),
                "set".into(),
                veth_ns.clone(),
                "master".into(),
                bridge.clone(),
            ]),
        )
        .await
        .context("attaching veth namespace-end to internal bridge")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "tuntap".into(),
                "add".into(),
                "dev".into(),
                tap.clone(),
                "mode".into(),
                "tap".into(),
            ]),
        )
        .await
        .context("creating tap device in namespace")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "link".into(),
                "set".into(),
                "dev".into(),
                tap.clone(),
                "address".into(),
                tap_mac(id),
            ]),
        )
        .await
        .context("setting tap MAC address")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "link".into(),
                "set".into(),
                tap.clone(),
                "master".into(),
                bridge.clone(),
            ]),
        )
        .await
        .context("attaching tap to internal bridge")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "addr".into(),
                "add".into(),
                ns_ip,
                "dev".into(),
                bridge.clone(),
            ]),
        )
        .await
        .context("assigning internal bridge address")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "link".into(),
                "set".into(),
                veth_ns.clone(),
                "up".into(),
            ]),
        )
        .await
        .context("bringing up veth namespace-end")?;
        run_checked(
            "ip",
            &in_ns(vec!["link".into(), "set".into(), tap.clone(), "up".into()]),
        )
        .await
        .context("bringing up tap")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "link".into(),
                "set".into(),
                bridge.clone(),
                "up".into(),
            ]),
        )
        .await
        .context("bringing up internal bridge")?;
        run_checked(
            "ip",
            &in_ns(vec![
                "route".into(),
                "add".into(),
                "default".into(),
                "via".into(),
                gateway.clone(),
            ]),
        )
        .await
        .context("adding default route in namespace")?;

        // Host-level: allow the namespace to reach the outside world.
        run_checked("sysctl", &["-w".into(), "net.ipv4.ip_forward=1".into()])
            .await
            .context("enabling IP forwarding")?;
        dataplane::apply_subnet_masquerade(&nft_table, &ns_subnet)
            .context("adding NAT masquerade rule")?;

        // Give the guest (via tap -> bridge) a real, usable address: a
        // dnsmasq DHCP server bound only to this namespace's bridge
        // (--bind-interfaces keeps it off the wildcard :67/:53 sockets, so
        // it can't collide with any other DHCP/DNS server already running
        // on the host in the default namespace). See `dnsmasq_args` for how
        // upstream DNS is chosen.
        std::fs::create_dir_all(&dhcp_dir).context("creating dnsmasq state dir")?;
        let dnsmasq_log = dhcp_dir.join("dnsmasq.log");
        // A log left behind by an earlier run must not pass for this one's.
        let _ = std::fs::remove_file(&dnsmasq_log);
        let use_resolv_conf = match std::fs::read(RESOLV_CONF) {
            Ok(_) => true,
            Err(e) => {
                tracing::warn!(
                    vm = %id,
                    error = %e,
                    "{RESOLV_CONF} cannot be read; the guest's DNS is forwarded to {} only",
                    FALLBACK_DNS.join(" and ")
                );
                false
            }
        };
        let mut args = vec![
            "netns".into(),
            "exec".into(),
            netns.clone(),
            "dnsmasq".into(),
        ];
        args.extend(dnsmasq_args(
            &bridge,
            mac,
            &guest_ip,
            &dhcp_range_end,
            &dhcp_leasefile,
            use_resolv_conf,
        ));
        // LC_ALL=C: readiness is read from dnsmasq's own startup message,
        // which a localized build would otherwise translate.
        let mut child = fluxvm_core::process::spawn_logged_with_env(
            "ip",
            &args,
            &dnsmasq_log,
            &[("LC_ALL", "C")],
        )
        .await
        .context("spawning dnsmasq DHCP server")?;
        let dnsmasq_pid = child.id().context("dnsmasq exited immediately")?;
        let pidfile = dhcp_dir.join("dnsmasq.pid");
        std::fs::write(&pidfile, dnsmasq_pid.to_string()).context("recording dnsmasq pid")?;
        if let Err(e) = wait_for_dnsmasq(&mut child, &dnsmasq_log, DNSMASQ_START_TIMEOUT).await {
            // The process is gone and reaped, so `cleanup` must not signal
            // that pid again.
            let _ = std::fs::remove_file(&pidfile);
            return Err(e);
        }
        // spawn_logged detaches the process into its own process group
        // (see its doc comment) — it's meant to outlive this call, so drop
        // the handle without waiting on it, same as every other
        // long-running process this crate launches this way.
        drop(child);

        Ok(())
    }
    .await;

    match result {
        Ok(()) => Ok(NetnsHandle {
            netns,
            tap_name: tap,
            dhcp_leasefile,
            guest_ip,
            guest_cidr,
            gateway,
        }),
        Err(e) => {
            let _ = cleanup(&state_dir_buf, id, &netns).await;
            Err(e)
        }
    }
}

/// Deletes the namespace (which cascades: every interface inside it,
/// including the veth namespace-end and — since deleting either end of a
/// veth pair deletes both — the host-side veth end too) and removes the
/// nftables NAT table plus the ipam allocation. Best-effort: logs nothing on
/// its own, callers already log/ignore per the existing
/// `cleanup_tap`/`cleanup_macvtap` convention.
///
/// dnsmasq is killed explicitly *before* deleting the namespace: `ip netns
/// del` only removes the `/var/run/netns/<name>` handle, it doesn't touch
/// processes that still hold the namespace open (found live -- a namespace
/// with a still-running dnsmasq inside it survives its own deletion as a
/// nameless orphan, leaking every interface and the DHCP server along with
/// it, until that process is killed some other way).
pub async fn cleanup(state_dir: &Path, id: Uuid, netns: &str) -> Result<()> {
    let nft_table = nft_table_name(&short_id(id));
    let dir = dhcp_dir(netns);
    stop_dnsmasq(&dir).await;
    let _ = std::fs::remove_dir_all(&dir);
    let _ = dataplane::remove_nft_table(&nft_table);
    let state_dir = state_dir.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || IpamStore::load(&state_dir).release(id))
        .await
        .context("ipam release worker panicked")?;
    let _ = run_checked("ip", &["netns".into(), "del".into(), netns.into()]).await;
    // If the named netns handle was already dead (common after a crash or a
    // failed remount), `ip netns del` leaves the host veth behind and the
    // next VM can collide on the same 169.254.x.0/28 L3 address.
    let veth_host = host_veth_name(id);
    let _ = run_checked("ip", &["link".into(), "delete".into(), veth_host]).await;
    Ok(())
}

/// Re-bind `/var/run/netns/<name>` to `pid`'s network namespace when the named
/// handle is missing or points at a dead mount (`ip netns exec` → EINVAL).
/// QEMU keeps the live namespace open; the named path is only a convenience
/// handle for operators and `ip netns exec`.
pub async fn repair_named_netns(netns: &str, pid: u32) -> Result<()> {
    let netns = netns.to_string();
    let ok = run_checked(
        "ip",
        &["netns".into(), "exec".into(), netns.clone(), "true".into()],
    )
    .await
    .is_ok();
    if ok {
        return Ok(());
    }
    let ns_path = format!("/var/run/netns/{netns}");
    let proc_ns = format!("/proc/{pid}/ns/net");
    tokio::task::spawn_blocking(move || -> Result<()> {
        let _ = std::process::Command::new("umount").arg(&ns_path).status();
        let _ = fs::remove_file(&ns_path);
        fs::create_dir_all("/var/run/netns").context("creating /var/run/netns")?;
        // `ip netns add` creates a bind-mount file; mimic with touch+mount.
        fs::File::create(&ns_path).with_context(|| format!("creating {ns_path}"))?;
        let status = std::process::Command::new("mount")
            .args(["--bind", &proc_ns, &ns_path])
            .status()
            .context("mount --bind netns")?;
        if !status.success() {
            bail!("mount --bind {proc_ns} -> {ns_path} failed");
        }
        Ok(())
    })
    .await
    .context("repair_named_netns worker panicked")??;
    run_checked("ip", &["netns".into(), "exec".into(), netns, "true".into()])
        .await
        .context("named netns still unusable after repair")?;
    Ok(())
}

/// Looks up the guest's current DHCP-leased IP by MAC address from a
/// dnsmasq lease file (`<timestamp> <mac> <ip> <hostname> <client-id>` per
/// line, one per active lease). Returns `None` if the file doesn't exist
/// yet (guest hasn't completed a DHCP handshake), the MAC has no current
/// lease, or the file can't be read -- all treated as "not known yet"
/// rather than an error, since this is polled repeatedly until the guest
/// boots far enough to request an address.
pub fn guest_ip_from_lease(leasefile: &std::path::Path, mac: &str) -> Option<String> {
    let contents = std::fs::read_to_string(leasefile).ok()?;
    let mac = mac.to_ascii_lowercase();
    contents.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let _timestamp = fields.next()?;
        let lease_mac = fields.next()?;
        let ip = fields.next()?;
        if lease_mac.eq_ignore_ascii_case(&mac) {
            Some(ip.to_string())
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_tap_mac_is_derived_from_the_id_and_differs_from_the_guest_and_the_bridge() {
        let id = Uuid::parse_str("aabbccdd-eeff-0011-2233-445566778899").unwrap();
        let tap = super::tap_mac(id);
        assert_eq!(tap, "06:aa:bb:cc:dd:ee");
        assert_eq!(u8::from_str_radix(&tap[..2], 16).unwrap() & 0b11, 0b10);
        assert_ne!(tap, super::bridge_mac(id));
        // The guest MAC the KVM engine uses; a tap carrying it makes the bridge swallow replies to the guest.
        assert_ne!(tap, "52:54:00:9f:a9:2e");
    }

    #[test]
    fn the_bridge_mac_is_derived_from_the_id_and_is_never_the_guests() {
        let id = Uuid::parse_str("aabbccdd-eeff-0011-2233-445566778899").unwrap();
        let derived = super::bridge_mac(id);
        assert_eq!(derived, "0a:aa:bb:cc:dd:ee");
        // Locally administered, unicast: bit 1 set, bit 0 clear.
        assert_eq!(u8::from_str_radix(&derived[..2], 16).unwrap() & 0b11, 0b10);
        // A guest MAC (`52:54:..`, or whatever the caller supplies) can never equal it.
        assert_ne!(derived, "52:54:00:9f:a9:1e");
        assert_eq!(
            super::bridge_mac_args("br1a2b3c4d", &derived),
            [
                "link",
                "set",
                "dev",
                "br1a2b3c4d",
                "address",
                "0a:aa:bb:cc:dd:ee"
            ]
        );
        assert_eq!(
            super::bridge_mac_args("br1a2b3c4d", "52:54:00:9f:a9:1e"),
            [
                "link",
                "set",
                "dev",
                "br1a2b3c4d",
                "address",
                "52:54:00:9f:a9:1e"
            ]
        );
    }

    /// A `sh` whose command line names `dir`, standing in for a dnsmasq serving that namespace.
    fn server_named_by(dir: &Path) -> std::process::Child {
        std::process::Command::new("sh")
            .arg("-c")
            // A loop, not one command: a shell would exec a lone `sleep`, whose command line no longer names `dir`.
            .arg(format!(
                "while :; do sleep 1; done # {}/leases",
                dir.display()
            ))
            .spawn()
            .unwrap()
    }

    fn alive(pid: u32) -> bool {
        // `kill -0` succeeds for a zombie too, so look at the state.
        std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .map(|o| {
                let s = String::from_utf8_lossy(&o.stdout);
                !s.trim().is_empty() && !s.trim().starts_with('Z')
            })
            .unwrap_or(false)
    }

    #[tokio::test]
    async fn stop_dnsmasq_stops_the_server_the_pidfile_names() {
        let tmp = tempfile::tempdir().unwrap();
        let mut child = server_named_by(tmp.path());
        let pid = child.id();
        std::fs::write(tmp.path().join("dnsmasq.pid"), pid.to_string()).unwrap();
        // Reap it as soon as it dies, as the daemon's runtime does for the real one.
        let reaper = std::thread::spawn(move || child.wait());
        assert!(alive(pid));
        stop_dnsmasq(tmp.path()).await;
        reaper.join().unwrap().unwrap();
        assert!(!alive(pid));
    }

    #[tokio::test]
    async fn stop_dnsmasq_leaves_a_process_that_is_not_that_server() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        // The pid is reused by something that does not mention this namespace's directory.
        let mut child = server_named_by(other.path());
        let pid = child.id();
        std::fs::write(tmp.path().join("dnsmasq.pid"), pid.to_string()).unwrap();
        stop_dnsmasq(tmp.path()).await;
        assert!(alive(pid), "an unrelated process must not be killed");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[tokio::test]
    async fn stop_dnsmasq_without_a_pidfile_is_a_no_op() {
        let tmp = tempfile::tempdir().unwrap();
        stop_dnsmasq(tmp.path()).await;
    }
    use super::*;

    fn args(use_resolv_conf: bool) -> Vec<String> {
        dnsmasq_args(
            "br0",
            "52:54:00:12:36:01",
            "169.254.0.3",
            "169.254.0.14",
            Path::new("/run/x/leases"),
            use_resolv_conf,
        )
    }

    #[test]
    fn dnsmasq_ignores_resolv_conf_only_when_it_cannot_be_read() {
        assert!(!args(true).contains(&"--no-resolv".to_string()));
        let without = args(false);
        assert!(without.contains(&"--no-resolv".to_string()));
        assert!(without.contains(&"--server=1.1.1.1".to_string()));
        assert!(without.contains(&"--dhcp-range=169.254.0.3,169.254.0.14,1h".to_string()));
    }

    #[test]
    fn dnsmasq_does_not_read_the_hosts_configuration() {
        for use_resolv_conf in [true, false] {
            assert!(args(use_resolv_conf).contains(&"--conf-file=/dev/null".to_string()));
        }
    }

    async fn fake_dnsmasq(script: &str, timeout: Duration) -> (Result<()>, Child) {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("dnsmasq.log");
        let mut child =
            fluxvm_core::process::spawn_logged("sh", &["-c".into(), script.into()], &log)
                .await
                .unwrap();
        let result = wait_for_dnsmasq(&mut child, &log, timeout).await;
        (result, child)
    }

    #[tokio::test]
    async fn an_exit_during_startup_reports_what_dnsmasq_said() {
        let (result, _) = fake_dnsmasq(
            "echo 'dnsmasq: directory /etc/resolv.conf for resolv-file is missing, cannot poll' >&2; exit 5",
            Duration::from_secs(10),
        )
        .await;
        let message = format!("{:#}", result.unwrap_err());
        assert!(message.contains("exited during startup"), "{message}");
        assert!(message.contains("resolv-file is missing"), "{message}");
    }

    #[tokio::test]
    async fn an_exit_right_after_the_started_message_is_still_a_failure() {
        let (result, _) = fake_dnsmasq(
            "echo 'dnsmasq: started, version 2.92 cachesize 150' >&2; exit 3",
            Duration::from_secs(10),
        )
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn a_running_dnsmasq_that_reported_startup_is_accepted() {
        let (result, mut child) = fake_dnsmasq(
            "echo 'dnsmasq: started, version 2.92 cachesize 150' >&2; exec sleep 30",
            Duration::from_secs(10),
        )
        .await;
        result.unwrap();
        child.kill().await.unwrap();
    }

    #[tokio::test]
    async fn a_dnsmasq_that_never_reports_startup_is_killed() {
        let (result, mut child) = fake_dnsmasq("exec sleep 30", Duration::from_millis(300)).await;
        let message = format!("{:#}", result.unwrap_err());
        assert!(message.contains("did not finish starting"), "{message}");
        assert!(child.try_wait().unwrap().is_some());
    }
}
