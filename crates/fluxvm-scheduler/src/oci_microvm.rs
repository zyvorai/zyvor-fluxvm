// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! One microVM per container image on Linux (QEMU/KVM, x86_64).
//!
//! The guest is the same as on `vz` (`fluxvm-oci-init` as PID 1); only the plumbing differs. There is no
//! shared filesystem: `config.json` and the agent token are appended to the initramfs, and the builder VM
//! gets the layer blobs as an ext4 disk. Layers are unpacked inside that VM, so the host never parses an
//! image's tar.
//!
//! The guest has no network card. With `allow_hosts` its only way out is the host's allow-list proxy over vsock
//! ([`crate::microvm_egress`]). Everything that needs a card, and volumes, secrets and health checks, is refused.

use crate::VmManager;
use crate::oci_images;
use crate::oci_sandbox::{self, OCI_IMAGE_LABEL};
use crate::sandbox::SandboxCreateRequest;
use anyhow::{Context, Result, bail};
use fluxvm_core::agent_density::AgentProfile;
use fluxvm_core::config::Config;
use fluxvm_core::model::{BackendKind, CreateVmRequest, VmPatch, VmRecord};
use fluxvm_image::oci_boot::{self, OciBoot};
use fluxvm_image::oci_registry::{Arch, BlobStore, PulledImage};
use fluxvm_oci_init::config as init;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

const MIB: u64 = 1024 * 1024;
const MIN_MEMORY_MIB: u64 = 512;
/// Where init looks for the meta files, relative to the initramfs root.
const META: &str = "fluxvm/meta";

fn on_path(binary: &str) -> bool {
    if binary.contains('/') {
        return Path::new(binary).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(binary).is_file()))
}

/// Whether this host can run an image in its own microVM, apart from `/dev/kvm` (the caller checks that).
pub(crate) fn host_support(cfg: &Config) -> Result<(), String> {
    if !cfg!(target_arch = "x86_64") {
        return Err("one microVM per image is implemented on x86_64 Linux only so far".into());
    }
    for binary in [&cfg.qemu_binary, &cfg.qemu_img_binary] {
        if !on_path(binary) {
            return Err(format!("{binary} is not installed"));
        }
    }
    if !on_path("mke2fs") {
        return Err("mke2fs (e2fsprogs) is not installed".into());
    }
    if !Path::new("/dev/vhost-vsock").exists() {
        return Err("/dev/vhost-vsock is missing: modprobe vhost_vsock".into());
    }
    for value in [&cfg.apple.oci_kernel, &cfg.apple.oci_initrd] {
        let path = Path::new(value);
        let local = if path.is_absolute() {
            path.to_path_buf()
        } else {
            oci_boot::boot_dir(cfg).join(path)
        };
        // A catalog name is resolved (and downloaded) when the sandbox is created.
        if !local.is_file() && cfg.catalog.path.is_none() {
            return Err(format!(
                "{} is missing: build the OCI boot artifacts with scripts/build-oci-boot.sh",
                local.display()
            ));
        }
    }
    Ok(())
}

/// The base initramfs plus this VM's `config.json` and agent token, written 0600 into its workspace.
pub(crate) fn write_initrd(
    req: &CreateVmRequest,
    workspace: &Path,
    guest_cid: Option<u32>,
) -> Result<PathBuf> {
    let base = req
        .initrd
        .as_deref()
        .context("an OCI microVM needs an initrd")?;
    let mut config = req
        .apple
        .as_ref()
        .and_then(|a| a.init_config.clone())
        .context("an OCI microVM needs an init config")?;
    if config["egress_proxy"] == true {
        let cid = guest_cid.context("an OCI microVM with allow_hosts needs a vsock CID")?;
        config["egress_vsock_port"] = crate::microvm_egress::port_for(cid)?.into();
    }
    let token = req
        .agent
        .as_ref()
        .and_then(|a| a.token.as_deref())
        .context("an OCI microVM needs an agent token")?;
    let dest = workspace.join("initrd");
    write_initrd_to(base, &serde_json::to_vec(&config)?, Some(token), &dest)?;
    Ok(dest)
}

fn write_initrd_to(base: &Path, config: &[u8], token: Option<&str>, dest: &Path) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let base = std::fs::read(base).with_context(|| format!("reading {}", base.display()))?;
    let config_name = format!("{META}/{}", init::CONFIG_FILE);
    let token_name = format!("{META}/{}", init::TOKEN_FILE);
    let mut files: Vec<(&str, u32, &[u8])> = vec![(&config_name, 0o600, config)];
    if let Some(token) = token {
        files.push((&token_name, 0o600, token.as_bytes()));
    }
    let out = fluxvm_oci_init::cpio::append(base, &files);
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(dest)
        .and_then(|mut f| f.write_all(&out))
        .with_context(|| format!("writing {}", dest.display()))
}

async fn run_tool(program: &str, args: &[String], timeout: Duration) -> Result<()> {
    let child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("running {program}"))?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("{program} did not finish within {}s", timeout.as_secs()))??;
    if !out.status.success() {
        bail!(
            "{program} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Unpack `image` onto `disk` inside a throwaway QEMU VM with no network card. Returns its console.
pub(crate) async fn build_in_qemu(
    cfg: &Config,
    image: &PulledImage,
    boot: &OciBoot,
    store: &BlobStore,
    work: &Path,
    disk: &Path,
) -> Result<String> {
    // Only this image's blobs, in a filesystem of their own.
    let blobs = work.join("blobs");
    std::fs::create_dir_all(&blobs)?;
    let mut bytes = 0;
    for layer in &image.layers {
        let name = oci_images::digest_hex(&layer.digest)?;
        let from = store.blobs_dir().join(name);
        let to = blobs.join(name);
        if to.exists() {
            continue;
        }
        if std::fs::hard_link(&from, &to).is_err() {
            std::fs::copy(&from, &to).with_context(|| format!("copying {}", from.display()))?;
        }
        bytes += std::fs::metadata(&to)?.len();
    }
    let blobs_disk = work.join("blobs.ext4");
    let size_kib = (bytes + bytes / 8 + 64 * MIB) / 1024;
    run_tool(
        "mke2fs",
        &[
            "-q".into(),
            "-F".into(),
            "-t".into(),
            "ext4".into(),
            "-d".into(),
            blobs.display().to_string(),
            blobs_disk.display().to_string(),
            format!("{size_kib}k"),
        ],
        oci_images::BUILD_TIMEOUT,
    )
    .await?;

    let mut config = oci_images::unpack_config(image)?;
    if let init::InitConfig::Unpack(u) = &mut config {
        u.blobs_disk = Some("/dev/vdb".into());
    }
    let initrd = work.join("initrd");
    write_initrd_to(&boot.initrd, &serde_json::to_vec(&config)?, None, &initrd)?;

    let serial = work.join("serial.log");
    let memory = cfg.apple.oci_builder_memory_mib.max(256);
    let args: Vec<String> = [
        "-machine",
        "q35,accel=kvm",
        "-cpu",
        "host",
        "-smp",
        "2",
        "-m",
        &format!("{memory}M"),
        "-nodefaults",
        "-no-user-config",
        "-display",
        "none",
        "-no-reboot",
        "-nic",
        "none",
        "-sandbox",
        "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
        "-kernel",
        &boot.kernel.display().to_string(),
        "-initrd",
        &initrd.display().to_string(),
        "-append",
        &boot.cmdline,
        "-drive",
        &format!("file={},format=raw,if=virtio", disk.display()),
        "-drive",
        &format!(
            "file={},format=raw,if=virtio,readonly=on",
            blobs_disk.display()
        ),
        "-serial",
        &format!("file:{}", serial.display()),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    tracing::info!(image = %image.reference, digest = %image.manifest_digest, "building OCI rootfs");
    let ran = run_tool(&cfg.qemu_binary, &args, oci_images::BUILD_TIMEOUT)
        .await
        .context("running the rootfs builder VM");
    let log = String::from_utf8_lossy(&std::fs::read(&serial).unwrap_or_default()).into_owned();
    ran.with_context(|| format!("console: {}", oci_images::tail(&log, 8)))?;
    Ok(log)
}

/// What the first version of the Linux microVM cannot do is refused, never dropped.
fn refuse_unsupported(req: &SandboxCreateRequest) -> Result<()> {
    let Some(oci) = &req.oci else {
        bail!("not an OCI sandbox request");
    };
    for (set, what) in [
        (!oci.ports.is_empty(), "published ports"),
        (!oci.expose.is_empty(), "expose"),
        (!oci.gateway_hosts.is_empty(), "gateway_hosts"),
        (!oci.networks.is_empty(), "private networks"),
        (!oci.hosts.is_empty(), "hosts entries"),
        (!req.volumes.is_empty(), "volumes"),
        (!oci.secret_env.is_empty(), "secret_env"),
        (oci.healthcheck.is_some(), "health checks"),
    ] {
        if set {
            bail!("a microVM for an image on Linux does not have {what} yet");
        }
    }
    if let Some(p) = &oci.platform
        && Arch::parse(p)? != Arch::Amd64
    {
        bail!("a microVM on this host runs linux/amd64 images only: there is no emulation");
    }
    Ok(())
}

impl VmManager {
    pub(crate) async fn create_oci_microvm(
        self: &std::sync::Arc<Self>,
        req: SandboxCreateRequest,
        token_tenant: Option<&str>,
        created_by_token: Option<&str>,
        launch: bool,
    ) -> Result<VmRecord> {
        refuse_unsupported(&req)?;
        let allow_hosts = crate::container_egress::parse_allow_hosts(&req.allow_hosts)?;
        if !launch {
            bail!(
                "creating a microVM for an image without starting it is not implemented on Linux"
            );
        }
        let decision = self
            .decide_runtime(&req)?
            .context("no runtime decision for an image")?;
        self.runtime_support()
            .vm_image
            .map_err(|why| anyhow::anyhow!("a microVM for an image cannot run here: {why}"))?;
        let mut oci = req.oci.clone().context("not an OCI sandbox request")?;
        // The guest is always the host's architecture here, so no Rosetta.
        oci.platform = None;

        let (v, m) = AgentProfile::resolve(req.profile, req.vcpus, req.memory_mib);
        let vcpus = v.or(req.profile.map(AgentProfile::vcpus)).unwrap_or(1);
        let memory = m
            .or(req.profile.map(AgentProfile::memory_mib))
            .unwrap_or(MIN_MEMORY_MIB);
        if vcpus == 0 {
            bail!("vcpus must be at least 1");
        }
        if memory < MIN_MEMORY_MIB {
            bail!("memory_mib must be at least {MIN_MEMORY_MIB} for a container sandbox");
        }
        let boot = oci_boot::resolve(&self.cfg).await?;
        let image = oci_images::pull(&self.cfg, &oci.image, Arch::Amd64).await?;
        crate::oci_policy::enforce(&self.cfg, &image, oci.policy_override, created_by_token)?;
        let process = init::resolve_process(&oci_sandbox::image_process(&image), &oci.overrides())?;
        let rootfs = oci_images::ensure_rootfs(&self.cfg, &image).await?;

        let name = req
            .name
            .clone()
            .unwrap_or_else(|| format!("sandbox-{}", uuid::Uuid::new_v4()));
        let mut create = oci_sandbox::build_create(
            &name,
            &rootfs,
            &boot,
            process,
            &oci,
            (vcpus, memory),
            true,
            &allow_hosts,
            Vec::new(),
            (Vec::new(), Vec::new()),
        )?;
        create.backend = BackendKind::Qemu;
        create.ttl_seconds = req.ttl_seconds;
        crate::sandbox::enforce_sandbox_tenant(&mut create, token_tenant)?;
        create.created_by_token = created_by_token.map(String::from);
        self.enforce_token_quotas(created_by_token, &create).await?;

        let id = self.create_with(create, true, false).await?.id;
        let ready = async {
            self.label_vz_sandbox(id).await?;
            let labels = BTreeMap::from(
                [
                    (oci_images::OCI_LABEL, image.manifest_digest.clone()),
                    (OCI_IMAGE_LABEL, image.reference.clone()),
                    (crate::container_sandbox::RUNTIME_LABEL, "vm".to_owned()),
                    (
                        "fluxvm.runtime.reason",
                        format!(
                            "{}; this microVM has no network card{}",
                            decision.reason,
                            if allow_hosts.is_empty() {
                                ""
                            } else {
                                ", only the allow-list proxy"
                            }
                        ),
                    ),
                ]
                .map(|(k, v)| (k.to_owned(), Some(v))),
            );
            self.patch(id, VmPatch { name: None, labels }).await?;
            self.wait_oci_ready(id, oci_sandbox::READY_TIMEOUT).await
        }
        .await;
        if let Err(e) = ready {
            let _ = self.delete(id).await;
            return Err(e.context("starting the OCI microVM"));
        }
        let record = self.get(id).await?;
        self.write_sandbox_proxy_meta(&record, req.http_proxy_port, &req.http_proxy_ports)
            .await?;
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(extra: serde_json::Value) -> SandboxCreateRequest {
        let mut v = serde_json::json!({"oci": {"image": "alpine"}});
        for (k, val) in extra.as_object().unwrap() {
            v[k] = val.clone();
        }
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn what_needs_a_network_card_or_a_share_is_refused() {
        assert!(refuse_unsupported(&req(serde_json::json!({}))).is_ok());
        assert!(
            refuse_unsupported(&req(serde_json::json!({"allow_hosts": ["example.com"]}))).is_ok()
        );
        for bad in [
            serde_json::json!({"oci": {"image": "a", "ports": ["8080:80"]}}),
            serde_json::json!({"oci": {"image": "a", "secret_env": {"K": "v"}}}),
            serde_json::json!({"oci": {"image": "a", "platform": "linux/arm64"}}),
            serde_json::json!({"oci": {"image": "a", "expose": [80]}}),
        ] {
            assert!(refuse_unsupported(&req(bad.clone())).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_a_guest_with_an_allow_list_is_given_a_port() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("base"), b"BASE").unwrap();
        for (egress_proxy, wanted) in [(true, true), (false, false)] {
            let request: CreateVmRequest = serde_json::from_value(serde_json::json!({
                "name": "m", "backend": "qemu", "image": "x", "initrd": dir.path().join("base"),
                "agent": {"enabled": true, "token": "t"},
                "apple": {"init_config": {"mode": "boot", "egress_proxy": egress_proxy}},
            }))
            .unwrap();
            let out = std::fs::read(write_initrd(&request, dir.path(), Some(7)).unwrap()).unwrap();
            let key = format!(
                "\"egress_vsock_port\":{}",
                crate::microvm_egress::port_for(7).unwrap()
            );
            assert_eq!(out.windows(key.len()).any(|w| w == key.as_bytes()), wanted);
        }
    }

    #[test]
    fn the_initrd_carries_the_config_and_token_and_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base");
        std::fs::write(&base, b"BASE").unwrap();
        let dest = dir.path().join("initrd");
        write_initrd_to(&base, b"{\"mode\":1}", Some("sekret"), &dest).unwrap();
        let out = std::fs::read(&dest).unwrap();
        assert!(out.starts_with(b"BASE"));
        for part in [
            "fluxvm/meta/config.json",
            "fluxvm/meta/agent.token",
            "sekret",
        ] {
            assert!(
                out.windows(part.len()).any(|w| w == part.as_bytes()),
                "{part}"
            );
        }
        let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
