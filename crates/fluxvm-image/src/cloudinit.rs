// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use fluxvm_core::{
    config::Config,
    model::{CloudInitPrimaryNic, CloudInitSpec, SSH_HOST_KEY_FILE, SSH_HOST_PUBLIC_KEY_FILE},
    private_fs,
    process::run_checked,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

fn yaml_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The marker the host key section starts with; it is always the last section of the user-data.
const HOST_KEY_SECTION: &str = "ssh_keys:\n";

/// The SSH host key kept in a workspace ([`SSH_HOST_KEY_FILE`]), as cloud-init takes it.
struct HostKey {
    private: String,
    public: String,
}

impl HostKey {
    fn read(dir: &Path) -> Result<Option<Self>> {
        let private = dir.join(SSH_HOST_KEY_FILE);
        if !private.is_file() {
            return Ok(None);
        }
        Ok(Some(Self {
            private: fs::read_to_string(&private).context("reading the guest's host key")?,
            public: fs::read_to_string(dir.join(SSH_HOST_PUBLIC_KEY_FILE))
                .context("reading the guest's public host key")?
                .trim()
                .to_owned(),
        }))
    }

    fn user_data(&self) -> String {
        let mut out = format!("{HOST_KEY_SECTION}  ed25519_private: |\n");
        for line in self.private.lines() {
            out.push_str(&format!("    {line}\n"));
        }
        out.push_str(&format!("  ed25519_public: {}\n", yaml_quote(&self.public)));
        out
    }

    /// A short name for this key, safe in an instance id.
    fn tag(&self) -> String {
        let b64 = self.public.split_whitespace().nth(1).unwrap_or_default();
        let mut tail: Vec<char> = b64
            .chars()
            .rev()
            .filter(char::is_ascii_alphanumeric)
            .take(12)
            .collect();
        tail.reverse();
        tail.into_iter().collect()
    }
}

/// Rebuilds the seed of the VM in `dir` around the host key now in `dir`, leaving the rest of what it was built from as it was. The
/// new image replaces the old file by rename, so a running guest keeps reading the one it has until its next start.
#[cfg(target_os = "macos")]
pub async fn rekey_seed(dir: &Path) -> Result<()> {
    let key = HostKey::read(dir)?.context("no host key to put in the seed")?;
    let old = fs::read_to_string(dir.join("user-data")).context("reading cloud-init user-data")?;
    let body = with_host_key(&old, &key);
    let staging = dir.join("reseed");
    let _ = fs::remove_dir_all(&staging);
    private_fs::create_dir(&staging)?;
    private_fs::write(&staging.join("user-data"), &body)?;
    private_fs::copy(&dir.join("meta-data"), &staging.join("meta-data"))?;
    let network = dir.join("network-config");
    let network = network.is_file().then_some(network);
    let seed = build_seed_hdiutil(
        &staging,
        &staging.join("user-data"),
        &staging.join("meta-data"),
        network.as_deref(),
    )
    .await?;
    fs::rename(seed, dir.join("seed.img"))?;
    fs::rename(staging.join("user-data"), dir.join("user-data"))?;
    let _ = fs::remove_dir_all(&staging);
    Ok(())
}

/// `user_data` with its host key section replaced by `key`'s (or added).
#[cfg(any(target_os = "macos", test))]
fn with_host_key(user_data: &str, key: &HostKey) -> String {
    let end = user_data
        .find(&format!("\n{HOST_KEY_SECTION}"))
        .map_or(user_data.len(), |at| at + 1);
    format!("{}{}", &user_data[..end], key.user_data())
}

/// Left in the guest once FluxVM has enabled netplan's boot unit, so someone who disables it later keeps it that way.
const NETPLAN_MARKER: &str = "/var/lib/cloud/fluxvm-netplan-enabled";

/// netplan 1.2 writes the network backend's configuration (under `/run`, so anew in every boot) from
/// `netplan-configure.service`. Kali's cloud image ships that unit disabled (its presets disable every service not listed),
/// so the guest has a network on its first boot, which cloud-init configures itself, and none after any stop and start.
/// Only a unit that exists and is `disabled` is enabled: guests without it (older netplan, no netplan), with it already
/// enabled, or with it masked are left alone.
fn netplan_boot_script() -> String {
    format!(
        "m={NETPLAN_MARKER}; [ -e $m ] && exit 0; [ \"$(systemctl is-enabled netplan-configure.service 2>/dev/null)\" = disabled ] || exit 0; systemctl enable netplan-configure.service && : > $m"
    )
}

/// Counts the redefinitions of the VM in `dir`; part of the instance id once there is one.
const REVISION_FILE: &str = "seed-revision";

fn instance_revision(dir: &Path) -> Option<u64> {
    fs::read_to_string(dir.join(REVISION_FILE))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Makes the next seed built in `dir` a new instance to cloud-init, which then applies it again.
pub fn bump_instance_revision(dir: &Path) -> Result<()> {
    let next = instance_revision(dir).unwrap_or(0) + 1;
    private_fs::write(&dir.join(REVISION_FILE), format!("{next}\n"))
        .context("writing the cloud-init seed revision")
}

/// `static_net`, when `ci.static_network` is set, is `(guest_cidr, gateway)`
/// -- e.g. `("169.254.12.35/28", "169.254.12.33")` -- from
/// `fluxvm_network::netns::NetnsHandle`/`PreparedNetwork`. Callers must
/// run network prep *before* this so that's available; `None` is only
/// valid when `ci.static_network` is false (checked by the caller, not
/// re-validated here, since which networking modes have a known address is
/// this module's caller's concern, not cloud-init seed-building's).
fn write_seed_files(
    dir: &Path,
    ci: &CloudInitSpec,
    static_net: Option<(&str, &str)>,
) -> Result<(PathBuf, PathBuf, Option<PathBuf>)> {
    let user_data = dir.join("user-data");
    let meta_data = dir.join("meta-data");
    let hostname = ci.hostname.clone().unwrap_or_else(|| "fluxvm-vm".into());
    let user = ci
        .user
        .clone()
        .unwrap_or_else(|| fluxvm_core::model::DEFAULT_CLOUD_USER.into());

    let mut body = String::from("#cloud-config\n");
    body.push_str(&format!("hostname: {}\n", yaml_quote(&hostname)));
    body.push_str("users:\n");
    body.push_str("  - default\n");
    body.push_str(&format!(
        "  - name: {}\n    sudo: ALL=(ALL) NOPASSWD:ALL\n    shell: /bin/bash\n",
        yaml_quote(&user)
    ));
    if !ci.ssh_authorized_keys.is_empty() {
        body.push_str("    ssh_authorized_keys:\n");
        for key in &ci.ssh_authorized_keys {
            body.push_str(&format!("      - {}\n", yaml_quote(key)));
        }
    }
    if !ci.packages.is_empty() {
        body.push_str("package_update: true\npackages:\n");
        for p in &ci.packages {
            body.push_str(&format!("  - {}\n", yaml_quote(p)));
        }
    }
    // bootcmd, not runcmd: it runs early, so a first boot that is cut short has still done it.
    body.push_str("bootcmd:\n");
    for cmd in ci.bootcmd.iter().chain([&netplan_boot_script()]) {
        body.push_str(&format!("  - [ sh, -c, {} ]\n", yaml_quote(cmd)));
    }
    if !ci.runcmd.is_empty() {
        body.push_str("runcmd:\n");
        for cmd in &ci.runcmd {
            body.push_str(&format!("  - [ bash, -lc, {} ]\n", yaml_quote(cmd)));
        }
    }
    if !ci.write_files.is_empty() {
        body.push_str("write_files:\n");
        for f in &ci.write_files {
            body.push_str(&format!("  - path: {}\n", yaml_quote(&f.path)));
            if let Some(perms) = &f.permissions {
                body.push_str(&format!("    permissions: {}\n", yaml_quote(perms)));
            }
            body.push_str("    encoding: b64\n");
            body.push_str(&format!(
                "    content: {}\n",
                yaml_quote(&B64.encode(f.content.as_bytes()))
            ));
        }
    }

    let mut instance = hostname.clone();
    if let Some(key) = HostKey::read(dir)? {
        body.push_str(&key.user_data());
        // An image that already ran cloud-init under this name (a clone) must take it for a new instance, or it keeps the
        // host key of the machine it was copied from.
        instance = format!("{hostname}-{}", key.tag());
    }
    if let Some(n) = instance_revision(dir) {
        instance = format!("{instance}-r{n}");
    }
    private_fs::write(&user_data, body).context("writing cloud-init user-data")?;
    // JSON, not `key: value` lines: it is also valid YAML for cloud-init, and CirrOS's NoCloud reader parses
    // meta-data as JSON only ("json2fstree failed"), which left its guests waiting on a metadata service that
    // does not exist instead of using this seed.
    private_fs::write(
        &meta_data,
        format!(
            "{}\n",
            serde_json::json!({"instance-id": instance, "local-hostname": hostname})
        ),
    )?;

    let network_config = dir.join("network-config");
    let nics = static_nic_entries(ci);
    if ci.static_network && ci.primary_nic.is_some() {
        anyhow::bail!("cloud_init.primary_nic cannot be combined with cloud_init.static_network");
    }
    let network_config = if let Some(primary) = &ci.primary_nic {
        // No catch-all DHCP entry: the guest's other cards are left as they are without a network-config, where
        // cloud-init's fallback configures one card only.
        let netcfg = format!(
            "version: 2\nethernets:\n{}{nics}",
            primary_nic_entry(primary, ci.mtu)
        );
        private_fs::write(&network_config, netcfg).context("writing cloud-init network-config")?;
        Some(network_config)
    } else if ci.static_network {
        let (cidr, gateway) = static_net
            .context("static_network is set but no address was prepared -- network prep must run before build_seed")?;
        // `match: {name: en*}` rather than a specific interface name: which
        // predictable name (enp0s1, ens3, eth0, ...) a given kernel/udev
        // combination assigns isn't known ahead of boot, and this is the
        // netplan-supported way to say "whichever the single real NIC is".
        let mtu = ci
            .mtu
            .map(|m| format!("      mtu: {m}\n"))
            .unwrap_or_default();
        let netcfg = format!(
            "network:\n  version: 2\n  ethernets:\n    guestnet0:\n      match:\n        name: en*\n      dhcp4: false\n      addresses:\n        - {cidr}\n      routes:\n        - to: default\n          via: {gateway}\n{mtu}{nics}"
        );
        private_fs::write(&network_config, netcfg).context("writing cloud-init network-config")?;
        Some(network_config)
    } else if !nics.is_empty() || ci.mtu.is_some() {
        // The catch-all DHCP match is the one the macOS seed writes by default; the static entries sort before it
        // (`fluxvm-nic*` < `vz-nic`), so a private card is claimed by its own entry and never runs DHCP.
        let mtu = ci
            .mtu
            .map(|m| format!("    mtu: {m}\n"))
            .unwrap_or_default();
        let netcfg = format!(
            "version: 2\nethernets:\n  vz-nic:\n    match:\n      name: \"e*\"\n    dhcp4: true\n    dhcp-identifier: mac\n{mtu}{nics}"
        );
        private_fs::write(&network_config, netcfg).context("writing cloud-init network-config")?;
        Some(network_config)
    } else {
        None
    };
    Ok((user_data, meta_data, network_config))
}

/// The network-config v2 entry for `ci.primary_nic`: matched by MAC, no DHCP, with its route and DNS servers.
fn primary_nic_entry(nic: &CloudInitPrimaryNic, mtu: Option<u16>) -> String {
    let mut out = format!(
        "  fluxvm-primary:\n    match:\n      macaddress: {}\n    dhcp4: false\n    dhcp6: false\n    addresses:\n      - {}\n",
        yaml_quote(&nic.mac.to_ascii_lowercase()),
        yaml_quote(&nic.address)
    );
    if let Some(gateway) = &nic.gateway {
        out.push_str(&format!(
            "    routes:\n      - to: default\n        via: {}\n",
            yaml_quote(gateway)
        ));
    }
    if !nic.dns.is_empty() {
        out.push_str("    nameservers:\n      addresses:\n");
        for server in &nic.dns {
            out.push_str(&format!("        - {}\n", yaml_quote(server)));
        }
    }
    if let Some(m) = mtu {
        out.push_str(&format!("    mtu: {m}\n"));
    }
    out
}

/// network-config v2 entries for `ci.static_nics`: matched by MAC, one static address, no DHCP, no link-local and no
/// router advertisements, so the card is configured as soon as networkd starts and is never waited on.
fn static_nic_entries(ci: &CloudInitSpec) -> String {
    let mut out = String::new();
    for (i, nic) in ci.static_nics.iter().enumerate() {
        out.push_str(&format!(
            "  fluxvm-nic{i}:\n    match:\n      macaddress: {}\n    dhcp4: false\n    dhcp6: false\n    accept-ra: false\n    link-local: []\n    addresses:\n      - {}\n",
            yaml_quote(&nic.mac),
            yaml_quote(&nic.address)
        ));
        if let Some(m) = nic.mtu {
            out.push_str(&format!("    mtu: {m}\n"));
        }
    }
    out
}

pub async fn build_seed(
    cfg: &Config,
    dir: &Path,
    ci: &CloudInitSpec,
    static_net: Option<(&str, &str)>,
) -> Result<PathBuf> {
    let (user_data, meta_data, network_config) = write_seed_files(dir, ci, static_net)?;
    let seed = dir.join("seed.img");
    // `cloud-localds` picks the image's mode itself, so it builds where only FluxVM can reach.
    let build = dir.join("seed-build");
    private_fs::create_dir(&build)?;
    let built = build.join("seed.img");
    let mut args = vec!["--disk-format".to_string(), "raw".to_string()];
    if let Some(network_config) = network_config.as_ref() {
        args.push("--network-config".into());
        args.push(network_config.display().to_string());
    }
    args.push(built.display().to_string());
    args.push(user_data.display().to_string());
    args.push(meta_data.display().to_string());

    #[cfg(target_os = "macos")]
    {
        // `cloud-localds` is a Linux package; macOS builds the same NoCloud ("cidata") ISO with hdiutil.
        let _ = (&args, cfg);
        return build_seed_hdiutil(dir, &user_data, &meta_data, network_config.as_deref()).await;
    }
    #[cfg(not(target_os = "macos"))]
    {
        run_checked(&cfg.cloud_localds_binary, &args).await?;
        publish_seed(&built, &seed)?;
        let _ = fs::remove_dir_all(&build);
        Ok(seed)
    }
}

/// Moves a seed built in a private directory to `seed`, owner-only.
fn publish_seed(built: &Path, seed: &Path) -> Result<()> {
    fs::set_permissions(built, fs::Permissions::from_mode(0o600))
        .context("restricting the cloud-init seed")?;
    fs::rename(built, seed).context("moving the cloud-init seed into place")
}

/// NoCloud seed as an ISO9660/Joliet image labelled `cidata`.
#[cfg(target_os = "macos")]
pub async fn build_seed_hdiutil(
    dir: &Path,
    user_data: &Path,
    meta_data: &Path,
    network_config: Option<&Path>,
) -> Result<PathBuf> {
    let staging = dir.join("seed-src");
    let _ = fs::remove_dir_all(&staging);
    private_fs::create_dir(&staging)?;
    private_fs::copy(user_data, &staging.join("user-data"))?;
    private_fs::copy(meta_data, &staging.join("meta-data"))?;
    match network_config {
        Some(nc) => {
            private_fs::copy(nc, &staging.join("network-config"))?;
        }
        // A MAC-based DHCP identity keeps the guest's address stable across network restarts on first boot.
        None => private_fs::write(
            &staging.join("network-config"),
            "version: 2\nethernets:\n  vz-nic:\n    match:\n      name: \"e*\"\n    dhcp4: true\n    dhcp-identifier: mac\n",
        )?,
    }
    let seed = dir.join("seed.img");
    let build = dir.join("seed-build");
    let _ = fs::remove_dir_all(&build);
    private_fs::create_dir(&build)?;
    let built = build.join("seed.img");
    run_checked(
        "hdiutil",
        &[
            "makehybrid".into(),
            "-quiet".into(),
            "-iso".into(),
            "-joliet".into(),
            "-default-volume-name".into(),
            "cidata".into(),
            "-o".into(),
            built.display().to_string(),
            staging.display().to_string(),
        ],
    )
    .await?;
    // hdiutil may append `.iso`; keep a stable name for the backend.
    let iso = build.join("seed.img.iso");
    publish_seed(if iso.exists() { &iso } else { &built }, &seed)?;
    let _ = fs::remove_dir_all(&build);
    let _ = fs::remove_dir_all(&staging);
    Ok(seed)
}

/// Seed Cloud-init's NoCloud datasource inside a flat ext4 VM clone.
/// This avoids cloud-localds and a second virtio disk in the native engine.
pub fn inject_nocloud_raw(
    disk: &Path,
    dir: &Path,
    ci: &CloudInitSpec,
    static_net: Option<(&str, &str)>,
) -> Result<()> {
    let (user_data, meta_data, network_config) = write_seed_files(dir, ci, static_net)?;
    let base = "/var/lib/cloud/seed/nocloud";
    crate::raw_ext4::write_file(
        disk,
        &format!("{base}/user-data"),
        &fs::read(user_data)?,
        0o600,
    )?;
    crate::raw_ext4::write_file(
        disk,
        &format!("{base}/meta-data"),
        &fs::read(meta_data)?,
        0o600,
    )?;
    if let Some(network_config) = network_config {
        crate::raw_ext4::write_file(
            disk,
            &format!("{base}/network-config"),
            &fs::read(network_config)?,
            0o600,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod native_tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn embeds_nocloud_in_flat_ext4_without_cloud_localds() {
        if Command::new("mkfs.ext4").arg("-V").output().is_err()
            || Command::new("debugfs").arg("-V").output().is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("root.raw");
        fs::File::create(&disk)
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
        assert!(
            Command::new("mkfs.ext4")
                .args(["-q", "-F"])
                .arg(&disk)
                .status()
                .unwrap()
                .success()
        );
        inject_nocloud_raw(&disk, dir.path(), &CloudInitSpec::default(), None).unwrap();
        let output = Command::new("debugfs")
            .args(["-R", "cat /var/lib/cloud/seed/nocloud/user-data"])
            .arg(&disk)
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stdout).starts_with("#cloud-config"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxvm_core::model::CloudInitNic;
    #[cfg(unix)]
    use std::process::Command;

    fn spec(nics: Vec<CloudInitNic>) -> CloudInitSpec {
        CloudInitSpec {
            static_nics: nics,
            ..Default::default()
        }
    }

    fn put_key(dir: &Path, name: &str) {
        fs::write(
            dir.join(SSH_HOST_KEY_FILE),
            format!(
                "-----BEGIN OPENSSH PRIVATE KEY-----\n{name}\n-----END OPENSSH PRIVATE KEY-----\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join(SSH_HOST_PUBLIC_KEY_FILE),
            format!("ssh-ed25519 AAAAC3Nza/{name} fluxvm\n"),
        )
        .unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_seed_and_what_goes_into_it_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        // Stands in for cloud-localds, which creates the image with whatever mode it likes.
        let tool = d.path().join("localds");
        fs::write(
            &tool,
            "#!/bin/sh\nfor a; do case $a in */seed.img) echo seed > \"$a\"; chmod 644 \"$a\";; esac; done\n",
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        // Left world-readable by an earlier version.
        fs::write(d.path().join("user-data"), "old").unwrap();
        let cfg = Config {
            cloud_localds_binary: tool.display().to_string(),
            ..Config::default()
        };
        let ci = CloudInitSpec {
            mtu: Some(1400),
            ..Default::default()
        };
        let seed = build_seed(&cfg, d.path(), &ci, None).await.unwrap();
        assert_eq!(seed, d.path().join("seed.img"));
        for f in ["user-data", "meta-data", "network-config", "seed.img"] {
            let mode = fs::metadata(d.path().join(f)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{f}");
        }
        assert!(!d.path().join("seed-build").exists());
    }

    #[test]
    fn a_workspace_host_key_goes_into_the_seed_and_names_a_new_instance() {
        let d = tempfile::tempdir().unwrap();
        let ci = CloudInitSpec {
            runcmd: vec!["true".into()],
            ..Default::default()
        };
        let (user, meta, _) = write_seed_files(d.path(), &ci, None).unwrap();
        assert!(!fs::read_to_string(&user).unwrap().contains("ssh_keys"));
        let first: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&meta).unwrap()).unwrap();
        assert_eq!(first["instance-id"], "fluxvm-vm");

        put_key(d.path(), "first");
        write_seed_files(d.path(), &ci, None).unwrap();
        let body = fs::read_to_string(&user).unwrap();
        assert!(body.contains(
            "\nssh_keys:\n  ed25519_private: |\n    -----BEGIN OPENSSH PRIVATE KEY-----\n    first\n"
        ));
        assert!(body.contains("ed25519_public: 'ssh-ed25519 AAAAC3Nza/first fluxvm'"));
        let meta: serde_json::Value = serde_json::from_str(&fs::read_to_string(&meta).unwrap())
            .expect("meta-data must be JSON (CirrOS cannot read YAML meta-data)");
        assert!(
            meta["instance-id"]
                .as_str()
                .unwrap()
                .starts_with("fluxvm-vm-")
        );
        assert_eq!(meta["local-hostname"], "fluxvm-vm");

        put_key(d.path(), "second");
        let swapped = with_host_key(&body, &HostKey::read(d.path()).unwrap().unwrap());
        assert!(swapped.contains("second") && !swapped.contains("first"));
        assert_eq!(swapped.matches("ssh_keys:").count(), 1);
        assert!(swapped.contains("runcmd:"));
    }

    #[test]
    fn boot_commands_are_written_as_shell_scripts() {
        let d = tempfile::tempdir().unwrap();
        let ci = CloudInitSpec {
            bootcmd: vec!["printf 'x\\n' > /f".into()],
            ..Default::default()
        };
        let (user, _, _) = write_seed_files(d.path(), &ci, None).unwrap();
        let body = fs::read_to_string(user).unwrap();
        assert!(
            body.contains("bootcmd:\n  - [ sh, -c, 'printf ''x\\n'' > /f' ]\n  - [ sh, -c,"),
            "{body}"
        );
    }

    #[test]
    fn every_seed_makes_sure_netplan_runs_at_boot() {
        let d = tempfile::tempdir().unwrap();
        let (user, _, _) = write_seed_files(d.path(), &CloudInitSpec::default(), None).unwrap();
        let body = fs::read_to_string(user).unwrap();
        let line = format!("  - [ sh, -c, {} ]\n", yaml_quote(&netplan_boot_script()));
        assert!(body.contains(&format!("bootcmd:\n{line}")), "{body}");
    }

    /// The boot script, run by a real `sh` with a stand-in `systemctl` that reports `state` and records `enable`.
    #[cfg(unix)]
    #[test]
    fn netplan_boot_unit_is_enabled_only_where_it_is_disabled() {
        use std::os::unix::fs::PermissionsExt;
        // (what `is-enabled` prints, its exit status, whether the unit must be enabled)
        for (state, status, enables) in [
            ("disabled", 1, true),
            ("enabled", 0, false),
            ("enabled-runtime", 0, false),
            ("static", 0, false),
            ("masked", 1, false),
            ("not-found", 4, false),
            ("", 1, false),
        ] {
            let d = tempfile::tempdir().unwrap();
            let calls = d.path().join("calls");
            let marker = d.path().join("marker");
            let fake = d.path().join("systemctl");
            fs::write(
                &fake,
                format!(
                    "#!/bin/sh\nif [ \"$1\" = is-enabled ]; then echo '{state}'; exit {status}; fi\necho \"$@\" >> '{}'\n",
                    calls.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
            let script =
                netplan_boot_script().replace(NETPLAN_MARKER, &marker.display().to_string());
            let run = || {
                let path = format!("{}:/usr/bin:/bin", d.path().display());
                let status = Command::new("/bin/sh")
                    .args(["-c", &script])
                    .env("PATH", path)
                    .status()
                    .unwrap();
                assert!(status.success(), "{state}");
            };
            run();
            let enabled = "enable netplan-configure.service\n";
            assert_eq!(
                fs::read_to_string(&calls).unwrap_or_default(),
                if enables { enabled } else { "" },
                "{state}"
            );
            // Later boots leave the unit alone, even if someone has disabled it again.
            run();
            assert_eq!(
                fs::read_to_string(&calls).unwrap_or_default(),
                if enables { enabled } else { "" },
                "{state}"
            );
        }
    }

    #[test]
    fn a_primary_card_is_static_from_the_first_boot() {
        let d = tempfile::tempdir().unwrap();
        let mut ci = spec(vec![]);
        ci.primary_nic = Some(CloudInitPrimaryNic {
            mac: "52:54:00:AB:CD:EF".into(),
            address: "192.168.1.20/24".into(),
            gateway: Some("192.168.1.1".into()),
            dns: vec!["192.168.1.1".into(), "1.1.1.1".into()],
        });
        let (_, _, nc) = write_seed_files(d.path(), &ci, None).unwrap();
        let body = fs::read_to_string(nc.expect("a network-config")).unwrap();
        assert!(
            body.starts_with("version: 2\nethernets:\n  fluxvm-primary:\n"),
            "{body}"
        );
        assert!(body.contains("macaddress: '52:54:00:ab:cd:ef'"), "{body}");
        assert!(body.contains("- '192.168.1.20/24'") && body.contains("via: '192.168.1.1'"));
        assert!(body.contains("      addresses:\n        - '192.168.1.1'\n        - '1.1.1.1'\n"));
        assert!(
            body.contains("dhcp4: false") && !body.contains("dhcp4: true"),
            "{body}"
        );

        ci.static_network = true;
        let err = write_seed_files(d.path(), &ci, Some(("10.0.0.2/28", "10.0.0.1"))).unwrap_err();
        assert!(err.to_string().contains("primary_nic"), "{err}");
    }

    #[test]
    fn private_cards_get_a_static_entry_and_no_dhcp() {
        let d = tempfile::tempdir().unwrap();
        let ci = spec(vec![CloudInitNic {
            mac: "02:e2:1f:84:d3:72".into(),
            address: "10.89.7.20/24".into(),
            mtu: None,
        }]);
        let (_, _, nc) = write_seed_files(d.path(), &ci, None).unwrap();
        let body = fs::read_to_string(nc.expect("a network-config")).unwrap();
        assert!(body.contains("name: \"e*\"") && body.contains("dhcp4: true"));
        let nic = body.split("fluxvm-nic0:").nth(1).unwrap();
        assert!(nic.contains("macaddress: '02:e2:1f:84:d3:72'"));
        assert!(nic.contains("dhcp4: false") && nic.contains("- '10.89.7.20/24'"));
        assert!(nic.contains("link-local: []") && nic.contains("accept-ra: false"));
        // "fluxvm-nic0" sorts before "vz-nic": networkd picks the first file that matches.
        assert!("fluxvm-nic0" < "vz-nic");
    }

    #[test]
    fn private_card_mtu_is_written_only_when_set() {
        let d = tempfile::tempdir().unwrap();
        let nic = |mtu| CloudInitNic {
            mac: "02:e2:1f:84:d3:72".into(),
            address: "10.89.7.20/24".into(),
            mtu,
        };
        let (_, _, nc) = write_seed_files(d.path(), &spec(vec![nic(Some(9000))]), None).unwrap();
        let body = fs::read_to_string(nc.unwrap()).unwrap();
        assert!(
            body.split("fluxvm-nic0:")
                .nth(1)
                .unwrap()
                .contains("mtu: 9000")
        );
        let d2 = tempfile::tempdir().unwrap();
        let (_, _, nc) = write_seed_files(d2.path(), &spec(vec![nic(None)]), None).unwrap();
        let body = fs::read_to_string(nc.unwrap()).unwrap();
        assert!(!body.split("fluxvm-nic0:").nth(1).unwrap().contains("mtu:"));
    }

    #[test]
    fn nat_mtu_goes_into_the_primary_cards_network_config() {
        let d = tempfile::tempdir().unwrap();
        let ci = CloudInitSpec {
            mtu: Some(1400),
            ..Default::default()
        };
        let (_, _, nc) = write_seed_files(d.path(), &ci, None).unwrap();
        let body = fs::read_to_string(nc.expect("a network-config")).unwrap();
        assert!(
            body.contains("dhcp4: true") && body.contains("    mtu: 1400\n"),
            "{body}"
        );
        // Without it the file is unchanged: no network-config at all (the macOS builder writes its own default).
        let (_, _, none) = write_seed_files(d.path(), &CloudInitSpec::default(), None).unwrap();
        assert!(none.is_none());
    }

    #[test]
    fn without_private_cards_nothing_changes() {
        let d = tempfile::tempdir().unwrap();
        let (_, _, nc) = write_seed_files(d.path(), &spec(vec![]), None).unwrap();
        assert!(nc.is_none());
    }
}
