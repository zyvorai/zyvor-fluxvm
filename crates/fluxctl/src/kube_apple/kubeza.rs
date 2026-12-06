// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `kube cluster --distro kubeza`: installing Zyvor Kubeza in a cluster's guests from an unpacked release bundle.
//!
//! The bundle is a directory on this host (`zyvor-kubeza-VERSION-linux-ARCH`). Its `zkube` binary is checked here against
//! the digest pinned below (or one given with `--zkube-sha256`) and again in the guest; `zkube` then checks the K3s files
//! it installs against its own pins. Nothing is downloaded by the guest for K3s (`--offline`).

use super::distro::{self, Opts};
use super::host::Host;
use super::lifecycle::{server_name, sh};
use super::model::*;
use super::script::{self, UnitOpts};
use anyhow::{Context, Result, bail};
use std::path::Path;

/// The Kubeza release the pins below belong to.
pub const VERSION: &str = "1.0.0";
/// SHA-256 of the `zkube` binary of that release, by architecture (from the release's `checksums.txt`).
const ZKUBE_PINS: [(&str, &str); 2] = [
    (
        "arm64",
        "f82514e6516578e44fdc19e7ad381db5617db3458a69d9d11947a5978d351787",
    ),
    (
        "amd64",
        "dbc1c0b76da78629dc84ecd0b593a4734ad2698d2e39335a180d6ec810eeba82",
    ),
];
const GUEST_DIR: &str = "/var/lib/fluxvm-kubeza";
const JOIN_KUBECONFIG: &str = "/root/fluxvm-join.kubeconfig";
const DROPIN: &str = "/etc/rancher/k3s/config.yaml.d/50-fluxvm.yaml";

/// A verified bundle, packed for the guests.
pub struct Bundle {
    tar: Vec<u8>,
    zkube_sha256: String,
}

pub fn load_bundle(dir: &Path, guest_arch: &str, sha256: Option<&str>) -> Result<Bundle> {
    let arch = if guest_arch == "x86_64" {
        "amd64"
    } else {
        "arm64"
    };
    let want = match sha256 {
        Some(s) if sha256_ok(s) => s.to_ascii_lowercase(),
        Some(s) => bail!("--zkube-sha256 {s:?} is not 64 hexadecimal characters"),
        None => ZKUBE_PINS
            .iter()
            .find(|(a, _)| *a == arch)
            .map(|(_, s)| (*s).to_owned())
            .context("no pinned zkube for this architecture")?,
    };
    let zkube = dir.join("zkube");
    let data = std::fs::read(&zkube).with_context(|| {
        format!(
            "reading {} (--kubeza-bundle is the unpacked zyvor-kubeza-{VERSION}-linux-{arch} directory)",
            zkube.display()
        )
    })?;
    let got = sha256_hex(&data);
    if got != want {
        bail!(
            "{} has SHA-256 {got}, not {want} (Kubeza {VERSION} linux/{arch}); for another release pass its published digest with --zkube-sha256",
            zkube.display()
        );
    }
    let mut entries = vec![];
    for e in std::fs::read_dir(dir)? {
        let n = e?.file_name().to_string_lossy().into_owned();
        if ["zkube", "versions.json", "checksums.txt", "manifests"].contains(&n.as_str())
            || n.starts_with("k3s")
        {
            entries.push(n);
        }
    }
    if !entries.iter().any(|n| n.starts_with("k3s-airgap-images")) {
        bail!(
            "{} has no k3s-airgap-images file: it is not an unpacked Kubeza bundle",
            dir.display()
        );
    }
    entries.sort();
    let out = std::process::Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .arg("-C")
        .arg(dir)
        .args(["-cf", "-"])
        .args(&entries)
        .output()
        .context("running tar on the bundle")?;
    if !out.status.success() {
        bail!(
            "packing the bundle failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(Bundle {
        tar: out.stdout,
        zkube_sha256: want,
    })
}

fn stage_script(sha: &str) -> String {
    assert!(sha256_ok(sha));
    format!(
        ": fluxvm-op kubeza-stage; set -eu; sudo -n rm -rf {GUEST_DIR}; sudo -n mkdir -p {GUEST_DIR}; \
         sudo -n tar -C {GUEST_DIR} --no-same-owner -xf -; \
         echo '{sha}  {GUEST_DIR}/zkube' | sudo -n sha256sum -c - >&2; \
         sudo -n install -m 0755 {GUEST_DIR}/zkube /usr/local/bin/zkube"
    )
}

/// Everything before `zkube`: the node's address and card (`$PRIV`, `$IFACE`) and FluxVM's own K3s settings, in a drop-in
/// because `zkube` owns `config.yaml`.
fn prologue(o: &UnitOpts<'_>, cluster_init: bool, agent_token_file: bool) -> String {
    let mut lines = vec!["flannel-iface: $IFACE".to_owned()];
    if cluster_init {
        lines.push("cluster-init: true".into());
    }
    if agent_token_file {
        lines.push(format!("agent-token-file: {}", script::AGENT_TOKEN_PATH));
    }
    format!(
        "set -eu; {} sudo -n modprobe br_netfilter overlay 2>/dev/null || true; \
         sudo -n mkdir -p /etc/rancher/k3s/config.yaml.d; printf '%s\\n' {} | sudo -n tee {DROPIN} >/dev/null; ",
        script::find_addr_script(o.private_net),
        lines
            .iter()
            .map(|l| format!("\"{l}\""))
            .collect::<Vec<_>>()
            .join(" ")
    )
}

/// Installs Kubeza on one fresh guest and starts it (or joins it).
pub(super) async fn bootstrap<H: Host>(
    h: &H,
    st: &State,
    node: &str,
    bundle: &Bundle,
    token: Option<&str>,
    agent_token: Option<&str>,
    unit: &UnitOpts<'_>,
) -> Result<()> {
    h.ssh(
        st,
        node,
        &stage_script(&bundle.zkube_sha256),
        Some(&bundle.tar),
    )
    .await
    .context("copying the Kubeza bundle into the guest")?;
    if let Some(t) = agent_token {
        h.ssh(
            st,
            node,
            &script::write_agent_token_script(),
            Some(t.as_bytes()),
        )
        .await
        .map_err(|e| anyhow::anyhow!("{}", redact(&e.to_string(), t)))?;
    }
    let mut o = Opts {
        node_name: node.to_owned(),
        tls_sans: if unit.role == Role::Server {
            std::iter::once("127.0.0.1".to_owned())
                .chain(unit.tls_sans.iter().cloned())
                .collect()
        } else {
            vec![]
        },
        join_url: unit.join_url.map(str::to_owned),
        airgap_dir: GUEST_DIR.into(),
        admin_kubeconfig: None,
    };
    let pre = prologue(unit, unit.cluster_init, agent_token.is_some());
    let (install, stdin) = match (unit.role, unit.join_url) {
        (Role::Server, None) => {
            o.validate()?;
            (distro::install_server_script(&o), None)
        }
        (Role::Server, Some(url)) => {
            let server = server_name(st)?;
            let kc = sh(h, st, &server, &script::kubeconfig_script()).await?;
            let kc = kc.replace("https://127.0.0.1:6443", url) + "\n";
            h.ssh(
                st,
                node,
                &format!("set -eu; sudo -n sh -c 'umask 077; cat > {JOIN_KUBECONFIG}'"),
                Some(kc.as_bytes()),
            )
            .await
            .map_err(|_| anyhow::anyhow!("{node}: writing the kubeconfig for the join failed"))?;
            o.admin_kubeconfig = Some(JOIN_KUBECONFIG.into());
            o.validate()?;
            (distro::install_server_script(&o), token)
        }
        (Role::Agent, _) => {
            o.validate()?;
            (distro::install_agent_script(&o), token)
        }
    };
    h.ssh(
        st,
        node,
        &format!("{pre}{install}"),
        stdin.map(str::as_bytes),
    )
    .await
    .map_err(|e| match token {
        Some(t) => anyhow::anyhow!("{}", redact(&e.to_string(), t)),
        None => e,
    })
    .context("installing Kubeza")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_is_checked_against_the_pin() {
        let d = tempfile::tempdir().unwrap();
        assert!(load_bundle(d.path(), "aarch64", None).is_err());
        std::fs::write(d.path().join("zkube"), "not it").unwrap();
        let e = load_bundle(d.path(), "aarch64", None)
            .err()
            .unwrap()
            .to_string();
        assert!(
            e.contains("f82514e6") && e.contains("--zkube-sha256"),
            "{e}"
        );
        let sha = sha256_hex(b"not it");
        // right digest, but no airgap images
        let e = load_bundle(d.path(), "aarch64", Some(&sha))
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("k3s-airgap-images"), "{e}");
        std::fs::write(d.path().join("k3s-airgap-images-arm64.tar.zst"), "x").unwrap();
        std::fs::write(d.path().join("secret.txt"), "x").unwrap();
        let b = load_bundle(d.path(), "aarch64", Some(&sha)).unwrap();
        let tar = String::from_utf8_lossy(&b.tar).into_owned();
        assert!(tar.contains("k3s-airgap-images") && !tar.contains("secret.txt"));
        assert!(ZKUBE_PINS.iter().all(|(_, s)| sha256_ok(s)));
    }

    #[test]
    fn the_drop_in_never_touches_zkube_files() {
        let u = UnitOpts {
            role: Role::Server,
            node: "a",
            tls_sans: &[],
            cluster_init: true,
            join_url: None,
            token_file: false,
            agent_token_file: true,
            flags: None,
            private_net: true,
        };
        let p = prologue(&u, true, true);
        assert!(p.contains("\"flannel-iface: $IFACE\" \"cluster-init: true\" \"agent-token-file: /etc/rancher/k3s/agent-token\""), "{p}");
        assert!(p.contains("config.yaml.d/50-fluxvm.yaml") && !p.contains("k3s/config.yaml >"));
    }
}
