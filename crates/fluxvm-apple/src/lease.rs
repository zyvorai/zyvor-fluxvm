// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Keeping the Mac's DHCP server (bootpd, for the shared NAT) and `vz` guests in agreement about addresses.
//!
//! A guest that resumes saved memory believes it still holds the address it had when saved, and sends nothing to say so. bootpd
//! meanwhile regards that address as free (a stopped guest releases its lease) and hands it to the next machine that asks, so two
//! running guests end up with one address. Unplugging and replugging the resumed guest's card makes it ask again: bootpd records
//! the lease, or gives the guest another address when someone else now has the old one.

use crate::{netlink, runner};
use fluxvm_core::model::{CreateVmRequest, NetworkSpec};
use std::{
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// bootpd's lease database, readable by everyone.
const LEASES: &str = "/var/db/dhcpd_leases";
/// How long the card stays unplugged: long enough for the guest to notice.
const UNPLUGGED: Duration = Duration::from_millis(300);
/// How long to wait for bootpd to record the guest's new request, after each unplug in turn. A guest that has only just resumed
/// often does not notice its card going away at all (seen for more than 5 s), so the card is unplugged again; the waits grow so
/// that a guest which is merely slow to ask is left alone long enough.
const RENEWAL_WAITS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(8),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub ip: String,
    /// Lower case, two digits per byte.
    pub mac: String,
    /// Unix seconds.
    pub expires: u64,
}

/// `2:db:90:41:a:f8` (bootpd drops leading zeros) and `02:DB:90:41:0A:F8` are the same card.
fn normalize_mac(m: &str) -> Option<String> {
    let parts: Vec<u8> = m
        .trim()
        .split(':')
        .map(|p| u8::from_str_radix(p, 16))
        .collect::<Result<_, _>>()
        .ok()?;
    (parts.len() == 6).then(|| {
        parts
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    })
}

/// The leases of Ethernet clients (`hw_address=1,<mac>`).
pub fn parse(text: &str) -> Vec<Lease> {
    text.split('}')
        .filter_map(|block| {
            let field = |name: &str| {
                block
                    .lines()
                    .find_map(|l| l.trim().strip_prefix(name)?.strip_prefix('='))
            };
            Some(Lease {
                ip: field("ip_address")?.trim().to_owned(),
                mac: normalize_mac(field("hw_address")?.strip_prefix("1,")?)?,
                expires: u64::from_str_radix(field("lease")?.trim().strip_prefix("0x")?, 16)
                    .ok()?,
            })
        })
        .collect()
}

fn read() -> Vec<Lease> {
    read_from(Path::new(LEASES))
}

fn read_from(database: &Path) -> Vec<Lease> {
    std::fs::read_to_string(database)
        .map(|t| parse(&t))
        .unwrap_or_default()
}

fn latest(leases: &[Lease], keep: impl Fn(&Lease) -> bool) -> Option<&Lease> {
    leases.iter().filter(|l| keep(l)).max_by_key(|l| l.expires)
}

/// The card bootpd last gave `ip` to.
fn holder<'a>(leases: &'a [Lease], ip: &str) -> Option<&'a Lease> {
    latest(leases, |l| l.ip == ip)
}

fn of_card<'a>(leases: &'a [Lease], mac: &str) -> Option<&'a Lease> {
    latest(leases, |l| l.mac == mac)
}

fn card(workspace: &Path) -> Option<String> {
    normalize_mac(&std::fs::read_to_string(workspace.join(runner::MAC_FILE)).ok()?)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether bootpd's latest word on `ip` is that it belongs to some other card than the one of the VM in `workspace`. `false` when
/// bootpd knows nothing about the address (a bridged guest) or the VM's card is unknown.
pub fn leased_to_another(workspace: &Path, ip: &str) -> bool {
    let Some(mine) = card(workspace) else {
        return false;
    };
    holder(&read(), ip).is_some_and(|l| l.mac != mine)
}

/// A card on a network whose addresses the guest asks a DHCP server for. A fork child keeps its parent's card address, so asking
/// again would only hand it the parent's address.
pub fn uses_dhcp(req: &CreateVmRequest, workspace: &Path) -> bool {
    !matches!(req.network, NetworkSpec::None)
        && !req
            .apple
            .as_ref()
            .is_some_and(|a| a.usernet.is_some() || a.vmnet.is_some())
        && !workspace.join(runner::MAC_SHARED_MARKER).exists()
}

/// Whether a guest that was paused still has a lease for the address it uses. A lease can run out, and be given away, while the
/// guest cannot renew it.
pub fn lease_lapsed(workspace: &Path) -> bool {
    let (Some(mine), Some(ip)) = (card(workspace), runner::read_guest_ip(workspace)) else {
        return false;
    };
    holder(&read(), &ip).is_some_and(|l| l.mac != mine || l.expires <= now())
}

/// How recent bootpd's lease for the card of the VM in `workspace` is (its expiry, `0` without one). Taken before a guest is
/// resumed, so that any request it makes from then on can be told from what bootpd already knew.
pub fn last_request(workspace: &Path) -> u64 {
    last_request_in(Path::new(LEASES), workspace)
}

fn last_request_in(database: &Path, workspace: &Path) -> u64 {
    card(workspace)
        .and_then(|m| of_card(&read_from(database), &m).map(|l| l.expires))
        .unwrap_or(0)
}

/// Makes the running guest of the VM in `workspace` ask for its address again, and records the answer. `since` is
/// [`last_request`] from before the guest was resumed: a resumed guest sometimes asks by itself, and then it is left alone.
/// Does nothing for a card that `fluxctl vz network off` unplugged. Fails only when the card could not be put back.
pub async fn renew(workspace: &Path, control_socket: &Path, since: u64) -> anyhow::Result<()> {
    renew_with(
        Path::new(LEASES),
        &RENEWAL_WAITS,
        workspace,
        control_socket,
        since,
    )
    .await
}

async fn renew_with(
    database: &Path,
    waits: &[Duration],
    workspace: &Path,
    control_socket: &Path,
    since: u64,
) -> anyhow::Result<()> {
    let link = match netlink::stored(workspace)? {
        Some(l) => l,
        None => netlink::NetworkLink::parse("default", None)?,
    };
    if link.mode == "off" {
        return Ok(());
    }
    // Only bootpd's NAT has a database to confirm against; a bridged guest reports its address itself.
    let Some(mine) = card(workspace).filter(|_| link.mode != "bridge") else {
        return replug(control_socket, &link).await;
    };
    let record = || -> std::io::Result<bool> {
        let leases = read_from(database);
        let Some(l) = of_card(&leases, &mine).filter(|l| l.expires > since && l.expires > now())
        else {
            return Ok(false);
        };
        std::fs::write(runner::ip_file(workspace), format!("{}\n", l.ip))?;
        Ok(true)
    };
    if record()? {
        return Ok(());
    }
    for wait in waits {
        replug(control_socket, &link).await?;
        let deadline = Instant::now() + *wait;
        while Instant::now() < deadline {
            if record()? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    tracing::warn!(
        workspace = %workspace.display(),
        "the guest did not ask for its address again; another guest may be given the one it uses"
    );
    Ok(())
}

/// Unplugs the card and puts it back as `link` says.
async fn replug(control_socket: &Path, link: &netlink::NetworkLink) -> anyhow::Result<()> {
    netlink::set(control_socket, &netlink::NetworkLink::parse("off", None)?).await?;
    tokio::time::sleep(UNPLUGGED).await;
    let mut tries = 0;
    while let Err(e) = netlink::set(control_socket, link).await {
        tries += 1;
        if tries == 5 {
            return Err(e.context("plugging the guest's network card back in"));
        }
        tokio::time::sleep(UNPLUGGED).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "{\n\tname=a\n\tip_address=192.168.64.2\n\thw_address=1,2:db:90:41:a:f8\n\tidentifier=1,2:db:90:41:a:f8\n\tlease=0x100\n}\n{\n\tname=b\n\tip_address=192.168.64.2\n\thw_address=1,2:0:3a:4b:c2:b4\n\tlease=0x200\n}\n{\n\tname=duid\n\tip_address=192.168.64.3\n\thw_address=ff,1:2\n\tlease=0x300\n}\n";

    #[test]
    fn leases_are_read_with_the_leading_zeros_bootpd_drops() {
        let l = parse(SAMPLE);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].mac, "02:db:90:41:0a:f8");
        assert_eq!(l[0].expires, 0x100);
        assert_eq!(normalize_mac("02:DB:90:41:0A:F8").unwrap(), l[0].mac);
        assert!(normalize_mac("2:db").is_none());
    }

    #[test]
    fn the_newest_lease_says_who_holds_an_address() {
        let l = parse(SAMPLE);
        assert_eq!(holder(&l, "192.168.64.2").unwrap().mac, "02:00:3a:4b:c2:b4");
        assert!(holder(&l, "192.168.64.9").is_none());
        assert_eq!(of_card(&l, "02:db:90:41:0a:f8").unwrap().expires, 0x100);
    }

    #[test]
    fn only_a_card_that_uses_dhcp_is_replugged() {
        let d = tempfile::tempdir().unwrap();
        let req = |v: serde_json::Value| -> CreateVmRequest {
            let mut r = serde_json::json!({"name":"s","backend":"vz","image":"i","vcpus":1,"memory_mib":512});
            r.as_object_mut()
                .unwrap()
                .extend(v.as_object().unwrap().clone());
            serde_json::from_value(r).unwrap()
        };
        let nat = req(serde_json::json!({"network":{"mode":"user"}}));
        assert!(uses_dhcp(&nat, d.path()));
        assert!(!uses_dhcp(
            &req(serde_json::json!({"network":{"mode":"none"}})),
            d.path()
        ));
        assert!(!uses_dhcp(
            &req(serde_json::json!({"network":{"mode":"user"},"apple":{"usernet":{}}})),
            d.path()
        ));
        std::fs::write(d.path().join(runner::MAC_SHARED_MARKER), "x").unwrap();
        assert!(!uses_dhcp(&nat, d.path()), "a fork child");
    }

    /// A runner whose guest notices only the `notices`th time its card is put back, and then gets `192.168.64.9`.
    async fn replugs_until_noticed(notices: usize, since: u64) -> (usize, Option<String>) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let d = tempfile::tempdir().unwrap();
        let database = d.path().join("leases");
        std::fs::write(d.path().join(runner::MAC_FILE), "02:db:90:41:0a:f8\n").unwrap();
        let lease = || {
            format!(
                "{{\n\tip_address=192.168.64.9\n\thw_address=1,2:db:90:41:a:f8\n\tlease=0x{:x}\n}}\n",
                now() + 3600
            )
        };
        // `notices == 0`: the resumed guest has asked by itself.
        if notices == 0 {
            std::fs::write(&database, lease()).unwrap();
        }
        // Unix socket paths are short, and the temp directory of a Mac is not.
        let socket = std::path::PathBuf::from(format!(
            "/tmp/fluxvm-lease-{}-{notices}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&socket);
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let plugged = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (seen, leases) = (plugged.clone(), database.clone());
        let server = tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut line = String::new();
                BufReader::new(&mut s).read_line(&mut line).await.unwrap();
                if line.contains("\"default\"")
                    && seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 == notices
                {
                    std::fs::write(&leases, lease()).unwrap();
                }
                s.write_all(b"{\"ok\":true}\n").await.unwrap();
            }
        });
        let waits = [Duration::from_millis(200); 3];
        renew_with(&database, &waits, d.path(), &socket, since)
            .await
            .unwrap();
        server.abort();
        let _ = std::fs::remove_file(&socket);
        (
            plugged.load(std::sync::atomic::Ordering::SeqCst),
            runner::read_guest_ip(d.path()),
        )
    }

    #[tokio::test]
    async fn a_guest_that_missed_the_unplug_is_unplugged_again() {
        let ip = Some("192.168.64.9".to_owned());
        assert_eq!(replugs_until_noticed(1, 0).await, (1, ip.clone()));
        assert_eq!(replugs_until_noticed(2, 0).await, (2, ip.clone()));
        // It gives up after the last wait, and leaves the recorded address alone.
        assert_eq!(replugs_until_noticed(9, 0).await, (3, None));
        // A request made since the resume is enough; an older lease is not.
        assert_eq!(replugs_until_noticed(0, now()).await, (0, ip));
        assert_eq!(replugs_until_noticed(0, now() + 7200).await, (3, None));
    }
}
