// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The cloud instance-metadata guard: guests must not reach the host's cloud credentials.
//!
//! A guest whose traffic is NATed or bridged through a cloud VM can ask 169.254.169.254 (AWS, GCP, Azure),
//! fd00:ec2::254 (AWS IPv6) or 168.63.129.16 (Azure wire server) and get the **host's** identity back. These rules
//! drop that traffic in the forward path, in a table of their own that the per-VM sandbox policies never touch and
//! that is not removed when a VM stops.
//!
//! Two tables, same rules: `inet fluxvm_metadata_guard` (routed and NATed guests, including the netns transport and
//! bridges with br_netfilter) and `bridge fluxvm_metadata_guard` (frames switched inside a bridge, which never reach
//! the inet forward hook). Both hook `forward` at priority -10 so they run before any per-VM chain, and both default
//! to `accept`: only the metadata addresses are dropped.
//!
//! Not covered, on purpose: QEMU user-mode networking (the QEMU process opens the connection as the host; its
//! cgroup egress policy is `loopback` by default, see `docs/qemu-egress.md`, and opening it to 169.254.169.254 is
//! the operator's explicit choice) and traffic from the host itself.
//!
//! **Proof level: golden tests of the rendered rules and of the report parser. The rules have never been loaded into
//! a kernel by this code on a real cloud host.**

use anyhow::{Context, Result};
use fluxvm_core::cloud_host::{METADATA_V4, METADATA_V6};
use std::io::Write;
use std::process::{Command, Stdio};

pub const TABLE: &str = "fluxvm_metadata_guard";

fn rules() -> String {
    format!(
        "        ip daddr {{ {v4} }} counter drop\n        ip6 daddr {{ {v6} }} counter drop\n",
        v4 = METADATA_V4.join(", "),
        v6 = METADATA_V6.join(", "),
    )
}

/// The nft script for one family (`inet` or `bridge`). Replacing is idempotent: the empty `table` line creates the
/// table if it is absent so the following `delete` cannot fail, then it is rebuilt.
pub fn render_table(family: &str) -> String {
    format!(
        "table {family} {TABLE}\n\
         delete table {family} {TABLE}\n\
         table {family} {TABLE} {{\n\
         \x20   chain forward {{\n\
         \x20       type filter hook forward priority -10; policy accept;\n\
         {rules}\
         \x20   }}\n\
         }}\n",
        rules = rules()
    )
}

pub fn render_inet() -> String {
    render_table("inet")
}
pub fn render_bridge() -> String {
    render_table("bridge")
}

fn run_script(script: &str) -> Result<()> {
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("running nft (install nftables)")?;
    child
        .stdin
        .take()
        .context("nft stdin")?
        .write_all(script.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        anyhow::bail!(
            "nft -f - failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// What `apply` managed. The inet table is required; the bridge table is best effort (a kernel without
/// `nf_tables_bridge`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Applied {
    pub inet: bool,
    pub bridge: Result<(), String>,
}

pub fn apply() -> Result<Applied> {
    if !cfg!(target_os = "linux") {
        anyhow::bail!("the metadata guard needs nftables on Linux");
    }
    run_script(&render_inet()).context("installing the inet metadata guard")?;
    let bridge = run_script(&render_bridge()).map_err(|e| format!("{e:#}"));
    Ok(Applied { inet: true, bridge })
}

pub fn remove() {
    for family in ["inet", "bridge"] {
        let _ = Command::new("nft")
            .args(["delete", "table", family, TABLE])
            .output();
    }
}

/// Does `nft list table ...` output show the guard with every address and a drop? Parsing, not trust: a table with
/// the right name but no rules does not count.
pub fn listing_has_guard(listing: &str) -> bool {
    listing.contains("hook forward")
        && listing.contains("drop")
        && METADATA_V4
            .iter()
            .chain(METADATA_V6.iter())
            .all(|a| listing.contains(a))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardState {
    pub inet: bool,
    pub bridge: bool,
}

/// Read the live state. `None` when nft cannot be run or listed (not root, no nftables): the caller says "could not
/// check", never "inactive".
pub fn state() -> Option<GuardState> {
    let list = |family: &str| -> Option<bool> {
        let out = Command::new("nft")
            .args(["list", "table", family, TABLE])
            .output()
            .ok()?;
        if out.status.success() {
            Some(listing_has_guard(&String::from_utf8_lossy(&out.stdout)))
        } else {
            let err = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
            // "No such file or directory": the table is not there. Anything else (permission) is unknown.
            err.contains("no such file").then_some(false)
        }
    };
    Some(GuardState {
        inet: list("inet")?,
        bridge: list("bridge")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN_INET: &str = "\
table inet fluxvm_metadata_guard
delete table inet fluxvm_metadata_guard
table inet fluxvm_metadata_guard {
    chain forward {
        type filter hook forward priority -10; policy accept;
        ip daddr { 169.254.169.254, 168.63.129.16 } counter drop
        ip6 daddr { fd00:ec2::254 } counter drop
    }
}
";

    #[test]
    fn inet_ruleset_is_golden() {
        assert_eq!(render_inet(), GOLDEN_INET);
    }

    #[test]
    fn bridge_ruleset_is_the_same_rules_in_the_bridge_family() {
        assert_eq!(render_bridge(), GOLDEN_INET.replace("inet", "bridge"));
    }

    #[test]
    fn the_chain_accepts_by_default_so_other_traffic_is_unchanged() {
        let r = render_inet();
        assert!(r.contains("policy accept;"));
        assert!(!r.contains("policy drop"));
        // exactly two drop rules, both on a destination address
        assert_eq!(r.matches("drop\n").count(), 2);
        assert!(r.contains("hook forward priority -10"));
    }

    #[test]
    fn every_documented_metadata_address_is_dropped() {
        let r = render_inet();
        for a in ["169.254.169.254", "168.63.129.16", "fd00:ec2::254"] {
            assert!(r.contains(a), "{a}");
        }
        // the netns transport uses 169.254.X.0/28: the guard must stay /32-exact, never a link-local range
        assert!(!r.contains("169.254.0.0/16") && !r.contains('/'));
    }

    #[test]
    fn listing_parser_requires_the_hook_the_drop_and_all_addresses() {
        let live = "table inet fluxvm_metadata_guard {\n\tchain forward {\n\t\ttype filter hook forward priority -10; policy accept;\n\t\tip daddr { 168.63.129.16, 169.254.169.254 } counter packets 0 bytes 0 drop\n\t\tip6 daddr fd00:ec2::254 counter packets 0 bytes 0 drop\n\t}\n}\n";
        assert!(listing_has_guard(live));
        assert!(!listing_has_guard(
            "table inet fluxvm_metadata_guard {\n}\n"
        ));
        assert!(!listing_has_guard(
            &live.replace("fd00:ec2::254", "fd00::1")
        ));
        assert!(!listing_has_guard(&live.replace("drop", "accept")));
    }
}
