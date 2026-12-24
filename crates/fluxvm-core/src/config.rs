// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::model::BackendKind;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub listen: String,
    pub state_dir: PathBuf,
    pub run_dir: PathBuf,
    /// Unix socket for a Docker Engine API shim. Empty disables.
    /// Use `{run_dir}` for the configured run directory. Default on macOS:
    /// `{run_dir}/docker.sock`; empty on other platforms.
    #[serde(default = "default_docker_sock")]
    pub docker_sock: String,
    pub qemu_binary: String,
    pub qemu_img_binary: String,
    /// Opens a stopped VM's disks for an incremental (CBT) backup, so its
    /// persistent dirty bitmaps are read and updated exactly as QEMU would.
    pub qemu_storage_daemon_binary: String,
    /// Only consulted when a `CreateVmRequest` has `shared_folders` — one
    /// instance is spawned per share, QEMU backend only.
    pub virtiofsd_binary: String,
    pub cloud_hypervisor_binary: String,
    pub ch_remote_binary: String,
    pub cloud_localds_binary: String,
    pub firecracker_binary: String,
    pub firecracker_kernel: Option<PathBuf>,
    /// Path to the in-tree `fluxvm-hypervisor` binary (agent-sandbox VMM).
    pub fluxvm_hypervisor_binary: String,
    /// Default kernel for `BackendKind::FluxVm` when the create request omits one.
    pub fluxvm_kernel: Option<PathBuf>,
    pub cloud_hypervisor_firmware: Option<PathBuf>,
    /// QEMU only: boot VMs with an empty `virtio-mem` device over their memory headroom (`max_memory_mib`), so memory
    /// can be added and taken back in small blocks while they run. Changes the guest's devices from the next start.
    #[serde(default)]
    pub qemu_virtio_mem: bool,
    /// QEMU only, optional: host-wide default for `req.firmware` when a
    /// request wants UEFI but omits the field -- mirrors
    /// `cloud_hypervisor_firmware`'s fallback role. Per-request
    /// `firmware` always wins when set.
    pub qemu_ovmf_code: Option<PathBuf>,
    /// QEMU only: a *template* OVMF_VARS.fd (read-only; never written to
    /// directly -- copied once per VM into `<workspace>/ovmf_vars.fd` on
    /// first launch, then that per-VM copy is reused/persisted across
    /// stop/start so enrolled keys and boot order survive). Required
    /// whenever a VM's effective firmware (`req.firmware` or
    /// `qemu_ovmf_code`) resolves to Some -- deliberately not
    /// synthesized (a wrong-size zero-filled file risks QEMU pflash
    /// errors or a vars store OVMF can't actually use), fails closed
    /// with a clear error instead of guessing. See
    /// docs/secure-boot-tpm.md.
    pub qemu_ovmf_vars_template: Option<PathBuf>,
    /// Extracted virtio-win tree (the virtio-win ISO's contents). When set,
    /// `POST /v1/images/import` injects viostor, vioscsi, NetKVM and
    /// vioserial into Windows guests offline. See docs/import-vmware.md.
    pub virtio_win_dir: Option<PathBuf>,
    /// QEMU only, consulted when `req.tpm` is set: the `swtpm` binary,
    /// resolved via $PATH like `virtiofsd_binary`/`qemu_binary`.
    pub swtpm_binary: String,
    pub default_bridge: Option<String>,
    pub reaper_interval_secs: u64,
    pub policy: Policy,
    pub auth: AuthConfig,
    /// Optional TLS for the REST API (server cert/key; optional client CA = mTLS).
    #[serde(default)]
    pub tls: TlsConfig,
    /// Settings of the `fluxctl` command line itself (`fluxctl config set cli.upgrade_url ...`). The daemon ignores them.
    #[serde(default)]
    pub cli: CliConfig,
    /// Per-unit prices for `fluxctl usage` and Studio's Usage page. All zero (the default) means no prices: units only.
    #[serde(default)]
    pub usage: UsageConfig,
    pub jailer: JailerConfig,
    pub catalog: CatalogConfig,
    pub storage: StorageConfig,
    /// Agent-sandbox features (AutoPause, egress, templates) — FluxVm backend.
    pub sandbox: SandboxConfig,
    /// Host networking switches that are not per VM (`[network]`).
    #[serde(default)]
    pub network: NetworkConfig,
    /// KVM engine for `BackendKind::FluxVm`: Firecracker child (default) or
    /// in-tree pure KVM via `fluxvm-hypervisor`.
    #[serde(default)]
    pub fluxvm_engine: FluxVmEngine,
    /// Measured / confidential-VM control-plane gates (Phase 6).
    #[serde(default)]
    pub security: SecurityConfig,
    /// `vz` backend settings (macOS): OCI sandbox boot artifacts and registry access.
    #[serde(default)]
    pub apple: AppleConfig,
    /// Guest-network observability (`/v1/netobs/*`).
    #[serde(default)]
    pub netobs: NetobsConfig,
    /// Detection of the Kubernetes and container runtimes already on the host (`[detect]`).
    #[serde(default)]
    pub detect: crate::detect::DetectConfig,
    /// Outbound event webhooks (`[[event_sinks]]`); see `docs/event-webhooks.md`.
    #[serde(default)]
    pub event_sinks: Vec<EventSinkConfig>,
    /// Where `POST /v1/vms/{id}/hibernate` writes a VM's RAM/CPU/device state
    /// (`<dir>/<id>/`). Defaults to `<state_dir>/hibernation`. Put it on
    /// storage every node mounts at the same path, next to shared root disks,
    /// and another node can resume the VM via `POST /v1/vms/import-hibernated`.
    #[serde(default)]
    pub hibernation_dir: Option<PathBuf>,
    /// Where `POST /v1/vms/{id}/diagnostics` writes incident bundles and
    /// guest memory dumps (`<dir>/<id>/<token>/`). Defaults to
    /// `<state_dir>/diagnostics`.
    #[serde(default)]
    pub diagnostics_dir: Option<PathBuf>,
    /// Largest guest (by configured memory) a diagnostics bundle may dump the
    /// memory of. Defaults to 16384 MiB; 0 disables memory dumps.
    #[serde(default)]
    pub diagnostics_max_memory_dump_mib: Option<u64>,
}

impl Config {
    /// Resolved Docker Engine API socket path, or `None` when the shim is off.
    pub fn docker_sock_path(&self) -> Option<PathBuf> {
        let raw = self.docker_sock.trim();
        if raw.is_empty() {
            return None;
        }
        let expanded = raw.replace("{run_dir}", &self.run_dir.to_string_lossy());
        Some(PathBuf::from(expanded))
    }

    /// The effective hibernation state directory.
    pub fn hibernation_dir(&self) -> PathBuf {
        self.hibernation_dir
            .clone()
            .unwrap_or_else(|| self.state_dir.join("hibernation"))
    }

    /// The effective diagnostics directory.
    pub fn diagnostics_dir(&self) -> PathBuf {
        self.diagnostics_dir
            .clone()
            .unwrap_or_else(|| self.state_dir.join("diagnostics"))
    }

    /// The effective memory dump size limit in MiB.
    pub fn diagnostics_max_memory_dump_mib(&self) -> u64 {
        self.diagnostics_max_memory_dump_mib.unwrap_or(16384)
    }
}

/// Guest-network observability: the daemon-wide flow/DNS observer behind `/v1/netobs/*`.
/// `FLUXVM_NETOBS=0` (or `off`/`false`) disables it regardless of `enabled`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetobsConfig {
    pub enabled: bool,
    /// Frames queued between datapaths and the observer before new ones are dropped (and counted).
    pub queue_frames: usize,
    /// Bytes of each frame the observer sees.
    pub snaplen: usize,
}

impl Default for NetobsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            queue_frames: 4096,
            snaplen: 2048,
        }
    }
}

impl NetobsConfig {
    /// `enabled`, unless the `FLUXVM_NETOBS` environment variable switches it off.
    pub fn effective_enabled(&self) -> bool {
        self.enabled_with_env(std::env::var("FLUXVM_NETOBS").ok().as_deref())
    }

    pub fn enabled_with_env(&self, env: Option<&str>) -> bool {
        let off = matches!(
            env.map(|v| v.trim().to_ascii_lowercase()).as_deref(),
            Some("0" | "off" | "false" | "no" | "disabled")
        );
        self.enabled && !off
    }
}

/// `vz` backend settings. See `docs/oci-sandboxes.md`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppleConfig {
    /// Kernel for OCI sandboxes: an absolute path, a catalog name, or a file in `<state_dir>/oci/boot`.
    /// Build it with `scripts/build-oci-boot.sh`.
    pub oci_kernel: String,
    /// Initramfs holding fluxvm-oci-init, the guest agent and mke2fs; resolved like `oci_kernel`.
    pub oci_initrd: String,
    /// Kernel command line for OCI sandbox and builder VMs.
    pub oci_cmdline: String,
    /// Memory for the short-lived VM that unpacks an image into its rootfs.
    pub oci_builder_memory_mib: u64,
    /// Registry logins for private images (public images need none).
    pub oci_registry_credentials: Vec<OciRegistryCredential>,
    /// Pre-booted OCI sandbox VMs kept waiting per size in `oci_warm_sizes`; a matching sandbox gets its image
    /// hot-attached to one instead of cold-booting. 0 turns the pool off.
    pub oci_warm_slots: usize,
    /// `VCPUSxMEMORY_MIB` shapes the pool keeps warm, e.g. `["1x512", "2x1024"]`.
    pub oci_warm_sizes: Vec<String>,
    /// A Linux guest's `console.log` moves to `console.log.1` (replacing it) past this size.
    pub serial_log_max_mib: u64,
    /// Loopback TCP port of the host OpenAI-compatible model server (MLX `mlx_lm.server`, llama.cpp
    /// `llama-server`, or `fluxctl infer serve --stand-in`). Used when a VM has `apple.host_gpu: true`.
    #[serde(default = "default_host_infer_port")]
    pub host_infer_port: u16,
}

fn default_host_infer_port() -> u16 {
    8080
}

impl Default for AppleConfig {
    fn default() -> Self {
        Self {
            oci_kernel: "oci-kernel".into(),
            oci_initrd: "oci-initrd".into(),
            // A virtio console on `vz`, the 8250 serial port under QEMU on Linux.
            oci_cmdline: if cfg!(target_os = "macos") {
                "console=hvc0 loglevel=4 panic=-1".into()
            } else {
                "console=ttyS0 loglevel=3 panic=-1".into()
            },
            oci_builder_memory_mib: 1024,
            oci_registry_credentials: Vec::new(),
            oci_warm_slots: 0,
            oci_warm_sizes: vec!["1x512".into()],
            serial_log_max_mib: 16,
            host_infer_port: default_host_infer_port(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OciRegistryCredential {
    /// Registry host as in the image reference, e.g. `ghcr.io` (Docker Hub is `registry-1.docker.io`).
    pub registry: String,
    pub username: String,
    /// Inline password or token; leave empty when `keychain_service` is set.
    #[serde(default)]
    pub password: String,
    /// macOS Keychain generic-password item (service name, account = `username`) holding the password, read at
    /// pull time, e.g. after `security add-generic-password -s fluxvm-ghcr -a me -w`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keychain_service: Option<String>,
}

/// Which guest runner backs the FluxVM hypervisor control plane.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FluxVmEngine {
    #[default]
    Firecracker,
    Kvm,
}

/// `/var/lib/fluxvm` on Linux; a per-user folder on macOS, where the daemon runs unprivileged.
fn default_state_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join("Library/Application Support/FluxVM");
    }
    "/var/lib/fluxvm".into()
}

/// `/run/fluxvm` on Linux; a short per-user directory on macOS (unix socket paths are limited to ~104 bytes).
fn default_run_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        // SAFETY: getuid has no preconditions and cannot fail.
        PathBuf::from(format!("/tmp/fluxvm-run-{}", unsafe { libc::getuid() }))
    } else {
        "/run/fluxvm".into()
    }
}

fn default_docker_sock() -> String {
    if cfg!(target_os = "macos") {
        "{run_dir}/docker.sock".into()
    } else {
        String::new()
    }
}

/// User-level settings of the `fluxctl` command line, kept in the same config file as everything else.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct CliConfig {
    /// Where `fluxctl upgrade` looks for releases (a GitHub-style releases URL or a mirror of one). Empty: the official one.
    pub upgrade_url: String,
    /// Set once `fluxctl` has offered to install shell completion, so it asks only one time.
    pub completion_offered: bool,
}

/// Prices for the usage report (`fluxctl config set usage.cpu_hour 0.04`). A rate of 0 (or less) is "not set"; with all of
/// them unset the report shows units only.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UsageConfig {
    /// Shown next to costs; no conversion is done.
    pub currency: String,
    /// Per CPU-hour actually used.
    pub cpu_hour: f64,
    /// Per GiB of memory given to a running VM, per hour.
    pub memory_gib_hour: f64,
    /// Per GiB read or written on the VM disk.
    pub disk_gib: f64,
    /// Per GiB sent or received over the network.
    pub network_gib: f64,
}

impl Default for UsageConfig {
    fn default() -> Self {
        Self {
            currency: "USD".into(),
            cpu_hour: 0.0,
            memory_gib_hour: 0.0,
            disk_gib: 0.0,
            network_gib: 0.0,
        }
    }
}

impl UsageConfig {
    /// A usable rate: positive and finite, else 0.
    pub fn rate(&self, r: f64) -> f64 {
        if r.is_finite() && r > 0.0 { r } else { 0.0 }
    }

    pub fn any_set(&self) -> bool {
        [
            self.cpu_hour,
            self.memory_gib_hour,
            self.disk_gib,
            self.network_gib,
        ]
        .iter()
        .any(|r| self.rate(*r) > 0.0)
    }

    pub fn currency_or_default(&self) -> String {
        if self.currency.trim().is_empty() {
            "USD".into()
        } else {
            self.currency.trim().to_owned()
        }
    }
}

/// `[network]`: host-wide networking switches.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    /// Drop guest traffic to the cloud instance-metadata addresses (169.254.169.254, fd00:ec2::254,
    /// 168.63.129.16). `auto` (the default) turns it on when the host is detected as an AWS, GCP or Azure VM
    /// and leaves other hosts unchanged; `true` forces it on, `false` off.
    pub block_metadata_from_guests: crate::cloud_host::GuardMode,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: "127.0.0.1:7788".into(),
            state_dir: default_state_dir(),
            run_dir: default_run_dir(),
            docker_sock: default_docker_sock(),
            qemu_binary: if cfg!(target_arch = "aarch64") {
                "qemu-system-aarch64".into()
            } else {
                "qemu-system-x86_64".into()
            },
            qemu_img_binary: "qemu-img".into(),
            qemu_storage_daemon_binary: "qemu-storage-daemon".into(),
            virtiofsd_binary: "virtiofsd".into(),
            cloud_hypervisor_binary: "cloud-hypervisor".into(),
            ch_remote_binary: "ch-remote".into(),
            cloud_localds_binary: "cloud-localds".into(),
            firecracker_binary: "firecracker".into(),
            firecracker_kernel: None,
            fluxvm_hypervisor_binary: "fluxvm-hypervisor".into(),
            fluxvm_kernel: None,
            cloud_hypervisor_firmware: None,
            qemu_virtio_mem: false,
            qemu_ovmf_code: None,
            qemu_ovmf_vars_template: None,
            virtio_win_dir: None,
            swtpm_binary: "swtpm".into(),
            default_bridge: Some("vmbr0".into()),
            reaper_interval_secs: 5,
            policy: Policy::default(),
            auth: AuthConfig::default(),
            tls: TlsConfig::default(),
            cli: CliConfig::default(),
            usage: UsageConfig::default(),
            jailer: JailerConfig::default(),
            catalog: CatalogConfig::default(),
            storage: StorageConfig::default(),
            sandbox: SandboxConfig::default(),
            network: NetworkConfig::default(),
            fluxvm_engine: FluxVmEngine::default(),
            security: SecurityConfig::default(),
            netobs: NetobsConfig::default(),
            detect: Default::default(),
            event_sinks: Vec::new(),
            apple: AppleConfig::default(),
            hibernation_dir: None,
            diagnostics_dir: None,
            diagnostics_max_memory_dump_mib: None,
        }
    }
}

/// One outbound event webhook (`[[event_sinks]]`). Behaviour lives in `fluxvm_api::event_sinks`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EventSinkConfig {
    /// Unique label used in logs and the dead-letter file.
    pub name: String,
    /// `http://` or `https://` endpoint that receives a JSON POST per event.
    pub url: String,
    /// Event-name prefixes to deliver (`vm.` matches `vm.start`); empty delivers every event.
    pub events: Vec<String>,
    /// File holding the HMAC-SHA256 secret (never the secret itself). Required.
    pub secret_file: Option<PathBuf>,
    /// Hosts or IP literals exempt from the SSRF guard (link-local / metadata addresses are refused otherwise).
    pub allow_hosts: Vec<String>,
    /// Events held per sink before new ones are dead-lettered as `queue_full`.
    pub queue_size: usize,
    /// Delivery attempts per event, first try included.
    pub max_attempts: u32,
    /// First retry delay in milliseconds; doubles each retry up to `backoff_max_ms`.
    pub backoff_base_ms: u64,
    pub backoff_max_ms: u64,
    /// Per-request timeout in seconds.
    pub timeout_secs: u64,
}

impl Default for EventSinkConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            url: String::new(),
            events: Vec::new(),
            secret_file: None,
            allow_hosts: Vec::new(),
            queue_size: 1024,
            max_attempts: 5,
            backoff_base_ms: 500,
            backoff_max_ms: 30_000,
            timeout_secs: 10,
        }
    }
}

/// Phase 6: measured / confidential launch gates.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SecurityConfig {
    /// Allow creating confidential-* VMs before a hardware integration run
    /// (exercises arg generation / admission only; does not assert memory protection).
    pub allow_unverified_confidential: bool,
    /// Set true only after a verified SEV-SNP hardware launch + evidence path.
    pub snp_launch_verified: bool,
    /// Set true only after a verified TDX hardware launch + evidence path.
    pub tdx_launch_verified: bool,
}

/// Agent-sandbox controls used with `BackendKind::FluxVm`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SandboxConfig {
    /// Idle seconds before AutoPause suspends a sandbox (0 = disabled).
    pub autopause_idle_secs: u64,
    /// How often the AutoPause scanner runs.
    pub autopause_scan_secs: u64,
    /// Idle seconds before a Running KVM-engine sandbox's balloon is inflated
    /// to give memory back to the host (0 = disabled). Should be shorter than
    /// `autopause_idle_secs`; the balloon is deflated again on activity.
    pub idle_balloon_secs: u64,
    /// Share of guest memory (percent, 1-90) an idle balloon reclaims.
    pub idle_balloon_percent: u8,
    /// Directories `POST /v1/snapshots/delete` may delete snapshots from. Empty = any directory (the call is
    /// admin-only and still removes only the five files of a snapshot whose metadata names exactly those files).
    pub snapshot_roots: Vec<std::path::PathBuf>,
    /// Idle seconds before a `vz` sandbox is hibernated: its memory is saved
    /// to disk and the VM stopped, freeing all of its RAM. The next request to
    /// it restores the saved state (0 = disabled). Should be longer than
    /// `autopause_idle_secs`.
    pub hibernate_idle_secs: u64,
    /// Domain allowlist for L7 egress (empty = no L7 filter).
    pub egress_allow_domains: Vec<String>,
    /// HTTP method/host/path rules for the L7 egress proxy, e.g.
    /// `allow GET docs.python.org/*` or `deny * */admin/*` (empty = off). See
    /// `docs/http-acl.md`.
    pub egress_http_rules: Vec<String>,
    /// Terminate TLS in the egress proxy so `egress_http_rules` also apply to
    /// HTTPS (`CONNECT` tunnels). Off by default; the guest must trust the CA
    /// in `egress_ca_cert`. See `docs/http-acl.md`.
    pub egress_tls_intercept: bool,
    /// PEM CA certificate used to sign per-host leaf certificates. Empty =
    /// `/var/lib/fluxvm/egress-ca.crt`. Generated (with the key) if absent.
    pub egress_ca_cert: String,
    /// PEM private key of that CA, written mode 0600. Empty =
    /// `/var/lib/fluxvm/egress-ca.key`.
    pub egress_ca_key: String,
    /// Destination ports an intercepted `CONNECT` may target (empty = 443).
    pub egress_tls_ports: Vec<u16>,
    /// Let intercepted tunnels reach loopback / private / link-local upstream
    /// addresses. Off by default so the proxy cannot be used to reach
    /// internal services or cloud metadata.
    pub egress_tls_allow_private: bool,
    /// Extra PEM root certificates trusted when the proxy verifies upstream
    /// servers (for a private CA). Verification is never disabled.
    pub egress_upstream_ca_file: String,
    /// Largest request or response body the egress proxy will stream, in bytes
    /// (default 1 GiB, `0` = unlimited). A larger request is refused with 413; a
    /// larger response is cut off with an error. See `docs/http-acl.md`.
    pub egress_max_body_bytes: u64,
    /// Bind address of the transparent-mode listener (empty = off). Point an
    /// nftables `redirect` for guest ports 80/443 at it, inside the guest's
    /// network namespace; it needs `egress_tls_intercept` for HTTPS. See
    /// `docs/http-acl.md`.
    pub egress_transparent_listen: String,
    /// Inject `Authorization` on matching Host (never exposed to the guest).
    pub credential_vault: Vec<CredentialInject>,
    /// Directory for OCI→template builds and snapshot templates.
    pub templates_dir: Option<PathBuf>,
    /// Root for named sandbox volumes (`SandboxCreateRequest.volumes`): a
    /// persistent host directory per `<tenant>/<name>`, shared into a QEMU
    /// sandbox over virtiofs. Defaults to `<state_dir>/volumes`.
    pub volumes_dir: Option<PathBuf>,
    /// Bind address for the live L7 egress proxy (empty = disabled).
    pub egress_proxy_listen: String,
    /// Default guest port for `/sandbox/{id}/…` when no port is in the path.
    #[serde(default = "default_http_proxy_port")]
    pub http_proxy_default_port: u16,
    /// vz backend: how many warm, snapshotted sandbox VMs to keep ready, so creating a default sandbox restores one in about
    /// two seconds instead of cold-booting for about eight. Each needs its own snapshot (a saved state is tied to its MAC), so
    /// this is also the number of sandboxes that can start fast at once. 0 turns it off. Default: 2 on macOS, 0 elsewhere.
    #[serde(default = "default_warm_slots")]
    pub warm_slots: usize,
    /// VM-edge dataplane. Legacy nftables is the default; native eBPF and
    /// Cilium-coexistence modes are explicit opt-ins.
    pub dataplane: DataplaneConfig,
    /// Rootless process sandboxes (`SandboxCreateRequest.procbox`).
    pub procbox: ProcboxConfig,
    /// FluxVM's own Linux container runtime and the default for `--runtime auto` (see `docs/linux-runtime.md`).
    pub container: ContainerRuntimeConfig,
}

/// `[sandbox.container]`: the native Linux container runtime and the runtime choice defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ContainerRuntimeConfig {
    /// Allow `runtime = "container"` sandboxes on Linux. On by default; it still needs the host to support it
    /// (`fluxctl doctor` says what is missing).
    pub enabled: bool,
    /// What a request without `runtime` gets: `auto`, `container` or `vm`.
    pub default_runtime: String,
    /// The trust level of a request that does not say: `dev`, `trusted`, `untrusted` or `agent`.
    /// `untrusted` (the default) makes `auto` pick a microVM.
    pub default_trust: String,
    /// Let callers run `untrusted`/`agent` workloads in a container by passing `allow_container_untrusted`.
    /// Off by default: a container shares the host kernel.
    pub allow_untrusted: bool,
    /// Defaults applied to every container, capped by the caller's own request never being above these maxima.
    pub default_memory_mib: u64,
    pub max_memory_mib: u64,
    pub default_pids: u64,
    pub max_pids: u64,
    /// Per-container TTL cap (0 = none); a request's `ttl_seconds` is used otherwise.
    pub max_ttl_seconds: u64,
    /// Path of the `fluxvm-container-run` launcher; empty = next to the daemon, then PATH.
    pub launcher: String,
    /// How containers are managed: `auto` (systemd when it is PID 1, else direct), `systemd` or `direct`.
    pub manager: String,
    /// Host directories a container may bind-mount from (`container.mounts`). Empty (the default): no bind mounts.
    /// A source must resolve to one of these or below it; keep them out of reach of untrusted users, and never the state dir.
    pub mount_roots: Vec<String>,
}

impl Default for ContainerRuntimeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default_runtime: "auto".to_string(),
            default_trust: "untrusted".to_string(),
            allow_untrusted: false,
            default_memory_mib: 512,
            max_memory_mib: 16384,
            default_pids: 512,
            max_pids: 32768,
            max_ttl_seconds: 0,
            launcher: String::new(),
            manager: "auto".to_string(),
            mount_roots: Vec::new(),
        }
    }
}

/// Server-side gate and caps for `procbox` sandboxes: a Landlock + seccomp
/// process confined to a per-sandbox workspace (see `docs/procbox-backend.md`).
/// A caller's requested limits are checked against these caps, never above.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcboxConfig {
    /// Off unless an operator turns it on: a process sandbox shares the host
    /// kernel, so it is a weaker boundary than a microVM.
    pub enabled: bool,
    /// Run with whatever the kernel can enforce and only warn about the rest.
    /// Default false: creating or running a sandbox fails closed instead.
    pub best_effort: bool,
    /// Allow requests to open outbound TCP ports (`net_ports`). Off = no network.
    pub allow_net: bool,
    pub default_timeout_secs: u64,
    pub max_timeout_secs: u64,
    pub default_memory_mib: u64,
    pub max_memory_mib: u64,
    /// `RLIMIT_NPROC` for every command (counts all processes of the daemon's UID).
    pub max_processes: u64,
    /// Cap on a workspace copied for a dry-run and on files written by the API.
    pub max_workspace_mib: u64,
    /// First uid of the pool sandbox commands are dropped to when the daemon
    /// runs as root. Each sandbox gets its own uid from
    /// `uid_base..uid_base + uid_count`, so `max_processes` (RLIMIT_NPROC) and
    /// file ownership are per sandbox. Pick a range no real account uses.
    pub uid_base: u32,
    /// Size of the uid pool = the most procbox sandboxes that can exist at
    /// once when the daemon is root. `0` disables the pool.
    pub uid_count: u32,
    /// Let a root daemon run commands as root when the uid pool is disabled
    /// (`uid_count = 0`). Off: creating or running a sandbox then fails with
    /// 503 instead of silently running as root.
    pub allow_root: bool,
    /// Namespace isolation for every command: `"off"`, `"auto"` (use private
    /// user/mount/pid/ipc/uts and, without network, net namespaces when the
    /// kernel allows, else report what was not enforced) or `"strict"`
    /// (refuse to run without them).
    pub isolation: String,
}

impl Default for ProcboxConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            best_effort: false,
            allow_net: false,
            default_timeout_secs: 30,
            max_timeout_secs: 300,
            default_memory_mib: 512,
            max_memory_mib: 2048,
            max_processes: 4096,
            max_workspace_mib: 1024,
            uid_base: 200_000,
            uid_count: 4096,
            allow_root: false,
            isolation: "auto".to_string(),
        }
    }
}

fn default_warm_slots() -> usize {
    if cfg!(target_os = "macos") { 2 } else { 0 }
}

fn default_http_proxy_port() -> u16 {
    8080
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            autopause_idle_secs: 0,
            autopause_scan_secs: 10,
            idle_balloon_secs: 0,
            idle_balloon_percent: 50,
            snapshot_roots: Vec::new(),
            hibernate_idle_secs: 0,
            egress_allow_domains: Vec::new(),
            egress_http_rules: Vec::new(),
            egress_tls_intercept: false,
            egress_ca_cert: String::new(),
            egress_ca_key: String::new(),
            egress_tls_ports: Vec::new(),
            egress_tls_allow_private: false,
            egress_upstream_ca_file: String::new(),
            egress_max_body_bytes: 1 << 30,
            egress_transparent_listen: String::new(),
            credential_vault: Vec::new(),
            templates_dir: None,
            volumes_dir: None,
            egress_proxy_listen: String::new(),
            http_proxy_default_port: default_http_proxy_port(),
            warm_slots: default_warm_slots(),
            dataplane: DataplaneConfig::default(),
            procbox: ProcboxConfig::default(),
            container: ContainerRuntimeConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DataplaneMode {
    /// Existing nftables implementation.
    Legacy,
    /// Primary FluxVM-owned TC/eBPF program pinned under `pin_root`.
    #[default]
    Ebpf,
    /// Verify Cilium is present, then attach FluxVM's VM-edge TC/eBPF
    /// program without modifying Cilium's private BPF maps.
    Cilium,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DataplaneConfig {
    pub mode: DataplaneMode,
    pub bpf_object: PathBuf,
    pub pin_root: PathBuf,
    /// If true, a dataplane load/attach failure fails VM creation/start.
    /// If false, FluxVM logs the failure and falls back to nftables.
    pub required: bool,
    /// If true, a VM that has no host-visible interface (user NAT, `network.mode = none`) is refused at create instead of
    /// running with no network policy, rate limit or flow records. Off by default: `required` is on by default and such VMs
    /// have always been let through, so turning this on is an explicit choice. Applies to the native dataplane modes only.
    pub require_edge: bool,
    /// Default action when no CIDR entry matches. `true` preserves the
    /// pre-eBPF allow-all behavior until an operator opts into deny-by-default.
    pub default_allow: bool,
    /// IPv4/IPv6 destination CIDRs allowed by the native eBPF LPM tries.
    /// IPv6 policy is native-only and will not silently downgrade to nftables.
    pub allow_cidrs: Vec<String>,
    /// L4 allowlist entries (`tcp/443`, `udp/53`, …).
    pub allow_ports: Vec<String>,
    /// Native eBPF fixed-window bandwidth ceiling (megabits/second).
    pub max_egress_mbps: Option<u32>,
    /// Native eBPF fixed-window packet-rate ceiling.
    pub max_egress_pps: Option<u32>,
    /// Allowed-flow ringbuf sampling: 0=off, N≈1/N packets.
    pub sample_rate: u32,
    /// Default outbound policy for the QEMU process of user-mode (slirp) guests, which have no host-visible interface
    /// for the tc dataplane to govern: `loopback` (default, nothing leaves), `allowlist`, `audit` or `open`. A policy
    /// set on the node (`PUT /v1/network/egress/defaults`) or on a VM overrides this.
    pub qemu_egress_mode: String,
    /// Rules for `qemu_egress_mode = "allowlist"`/`"audit"`: `cidr`, `cidr:tcp/443`, `cidr:udp/53`.
    pub qemu_egress_rules: Vec<String>,
    /// Optional standalone node-ingress XDP guard (disabled with Cilium).
    pub xdp: XdpConfig,
    /// VM service load-balancing and optional north-south host/XDP hooks.
    pub service: ServiceFabricConfig,
}

impl Default for DataplaneConfig {
    fn default() -> Self {
        Self {
            mode: DataplaneMode::Ebpf,
            bpf_object: "/usr/lib/fluxvm/bpf/fluxvm_tc.bpf.o".into(),
            pin_root: "/sys/fs/bpf/fluxvm".into(),
            required: true,
            require_edge: false,
            default_allow: true,
            allow_cidrs: Vec::new(),
            allow_ports: Vec::new(),
            max_egress_mbps: None,
            max_egress_pps: None,
            sample_rate: 0,
            qemu_egress_mode: "loopback".into(),
            qemu_egress_rules: Vec::new(),
            xdp: XdpConfig::default(),
            service: ServiceFabricConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceFabricConfig {
    /// Physical interfaces that act as north-south service edges. Empty means
    /// service VIPs are east-west/VM-edge only.
    pub north_south_interfaces: Vec<String>,
    /// Attach the optional XDP accelerator on north-south interfaces. This is
    /// rejected in dataplane.mode=cilium to avoid replacing Cilium's XDP hook.
    pub xdp_acceleration: bool,
    /// XDP service object. It reuses maps from the host TC service instance.
    pub xdp_object: PathBuf,
    /// Opt-in cgroup/connect{4,6} acceleration for node-local host sockets.
    /// Master switch attaches both v4 and v6. Fail-open: TC/XDP remains the
    /// canonical path if attach fails.
    pub cgroup_connect: bool,
    /// BPF object for cgroup/connect{4,6} (shares host TC pinmaps when attached).
    pub connect_object: PathBuf,
    /// Compiled map capacity tier (`S`/`M`/`L`). Selects tiered BPF objects
    /// (`fluxvm_service_tier_{S,M,L}.bpf.o`; default `M` uses `fluxvm_service.bpf.o`)
    /// and drives pressure-controller capacity. Changing tier forces a pin reload.
    pub map_tier: String,
    /// Soft pressure percent (conntrack) that triggers aggressive GC.
    pub pressure_soft_percent: u8,
    /// Hard pressure percent that closes the service guard and forces reload.
    pub pressure_hard_percent: u8,
    /// Enable per-service EDT pacing when services set `max_egress_mbps`.
    pub edt_enabled: bool,
    /// Interfaces where FluxVM may install/manage `fq` for EDT (never silent).
    pub edt_interfaces: Vec<String>,
    /// When true, run `tc qdisc replace … fq` on `edt_interfaces`.
    pub edt_manage_fq: bool,
    /// OTLP/HTTP JSON endpoint for FluxScope service flow export (optional).
    pub otlp_endpoint: Option<String>,
    /// Timeout for OTLP export requests in milliseconds.
    pub otlp_timeout_ms: u64,
}

impl Default for ServiceFabricConfig {
    fn default() -> Self {
        Self {
            north_south_interfaces: Vec::new(),
            xdp_acceleration: false,
            xdp_object: "/usr/lib/fluxvm/bpf/fluxvm_service_xdp.bpf.o".into(),
            cgroup_connect: false,
            connect_object: "/usr/lib/fluxvm/bpf/fluxvm_service_connect.bpf.o".into(),
            map_tier: "M".into(),
            pressure_soft_percent: 70,
            pressure_hard_percent: 90,
            edt_enabled: false,
            edt_interfaces: Vec::new(),
            edt_manage_fq: false,
            otlp_endpoint: None,
            otlp_timeout_ms: 5_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct XdpConfig {
    pub enabled: bool,
    pub interface: Option<String>,
    pub bpf_object: PathBuf,
    pub pin_root: PathBuf,
    pub required: bool,
    /// IPv4/IPv6 source CIDRs rejected at XDP.
    pub block_cidrs: Vec<String>,
}

impl Default for XdpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interface: None,
            bpf_object: "/usr/lib/fluxvm/bpf/fluxvm_xdp.bpf.o".into(),
            pin_root: "/sys/fs/bpf/fluxvm".into(),
            required: false,
            block_cidrs: Vec::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct CredentialInject {
    /// Match request Host / SNI (exact or suffix with leading `.`).
    pub host: String,
    /// Header value injected by the egress proxy (e.g. `Bearer …`).
    pub authorization: String,
}

// Hand-written so a `{:?}` of the config can never print the secret.
impl std::fmt::Debug for CredentialInject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialInject")
            .field("host", &self.host)
            .field("authorization", &"[redacted]")
            .finish()
    }
}

/// Settings for `StorageBackend::CephRbd` (see `model::StorageBackend`) —
/// unused by every other storage backend, which need no configuration at
/// all (LVM's volume group is read off the request's device path, NBD needs
/// nothing beyond `qemu-nbd` being installed). Ceph RBD support has not
/// been exercised against a real cluster in this project's own testing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// Ceph client identity used for both `rbd` CLI calls and QEMU's `rbd:`
    /// URI (`id=`, without the `client.` prefix).
    pub ceph_user: String,
    /// Path to `ceph.conf`. `None` lets the `rbd` CLI and QEMU fall back to
    /// their own default search paths (`/etc/ceph/ceph.conf`).
    pub ceph_conf: Option<PathBuf>,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            ceph_user: "admin".into(),
            ceph_conf: None,
        }
    }
}

/// Named, checksummed, optionally-signed base images — see
/// `fluxvm_image::catalog`. `path: None` (the default) disables the
/// catalog entirely: `CreateVmRequest.image` is always treated as a literal
/// path/URL, exactly like before this existed.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CatalogConfig {
    pub path: Option<PathBuf>,
    /// `[[catalog.trusted_signers]]` — named Ed25519 public keys, the same
    /// array-of-tables-with-a-keying-field shape `[[auth.tokens]]` already
    /// uses, rather than a bare list of keys with no attached identity.
    /// Empty (the default) means catalog entries don't need to be signed
    /// at all. Non-empty means *every* catalog entry used to create a VM
    /// must carry a valid signature from one of these keys — there is no
    /// per-entry opt-out. The matched entry's `name` is what
    /// `fluxvm_image::catalog::CatalogListEntry.signed_by` reports —
    /// real signer identity, derived fresh at verify time from which key
    /// actually matched, never trusted from anything the signed payload
    /// itself claims.
    pub trusted_signers: Vec<TrustedSigner>,
    /// Optional cosign/Sigstore identity strings. When non-empty, resolve
    /// shells out to `cosign verify-blob` against the local image path
    /// (requires `cosign` on PATH).
    pub cosign_identities: Vec<String>,
}

/// One named Ed25519 public key allowed to sign catalog entries -- see
/// `CatalogConfig::trusted_signers`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrustedSigner {
    /// A human-readable label for this key (e.g. "release-ci",
    /// "platform-team") -- never cryptographically verified itself (it's
    /// operator-asserted config, the same trust level `[[auth.tokens]]`'s
    /// own `name` field already has), just what gets reported back as
    /// `signed_by` once the *key* has verified a signature.
    pub name: String,
    /// Base64-encoded Ed25519 public key (32 bytes).
    pub public_key: String,
}

/// Firecracker-only: runs the VM through Firecracker's own `jailer` binary
/// (chroot, uid/gid drop, cgroups) instead of exec'ing `firecracker`
/// directly. `enabled: false` (the default) is a full no-op — every
/// Firecracker VM launches exactly as it did before this existed. QEMU and
/// Cloud Hypervisor have no jailer equivalent and ignore this entirely.
///
/// Production profiles should set `enforce = true` (or `auth.require` with a
/// non-loopback `listen`): Firecracker launches then fail closed unless
/// `enabled` is also true. See docs/capability-figures.md.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct JailerConfig {
    pub enabled: bool,
    /// When true, refuse Firecracker launches (and `fluxctl serve` if
    /// Firecracker is an allowed backend) unless `enabled` is also true.
    /// Independently, `Config::jailer_required` is true when
    /// `auth.require` and listen is non-loopback — matching Firecracker's
    /// "production via jailer only" rule without surprising loopback labs.
    #[serde(default)]
    pub enforce: bool,
    pub jailer_binary: String,
    /// The uid/gid `jailer` drops privileges to after chrooting — must be
    /// non-root and (for a real security boundary) not shared with any
    /// other tenant's jail. Defaults match the values commonly used in
    /// Firecracker's own getting-started docs; change them for anything
    /// beyond a single-tenant host.
    pub uid: u32,
    pub gid: u32,
    /// When both are set, each non-empty tenant is assigned one unused uid
    /// inside `[uid_range_start, uid_range_start + uid_range_len)` and that
    /// assignment is stored under the state directory. The configured `gid`
    /// is unchanged. Unset keeps the single host-wide `uid`/`gid`.
    #[serde(default)]
    pub uid_range_start: Option<u32>,
    #[serde(default)]
    pub uid_range_len: Option<u32>,
    /// Base directory jailer creates `<exec-file-name>/<vm-id>/root/` under.
    /// Must be on the same filesystem as `state_dir` for the hardlink-based
    /// resource placement in `fluxvm-firecracker` to avoid falling back
    /// to a full copy of the (potentially multi-GB) rootfs.
    pub chroot_base_dir: PathBuf,
}

impl Default for JailerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            enforce: false,
            jailer_binary: "jailer".into(),
            uid: 123,
            gid: 100,
            uid_range_start: None,
            uid_range_len: None,
            chroot_base_dir: "/srv/jailer".into(),
        }
    }
}

impl JailerConfig {
    /// Host-wide jail identity. Per-tenant ids are allocated by
    /// [`assign_tenant_uid`], which persists them so two tenants cannot
    /// hash onto the same uid.
    pub fn identity_for_tenant(&self, _tenant: Option<&str>) -> (u32, u32) {
        (self.uid, self.gid)
    }
}

/// Allocate a stable jailer uid for `tenant`. The same tenant keeps its uid.
/// The range is never aliased: a full range returns an error. `gid` stays
/// the configured group.
pub fn assign_tenant_uid(
    state_dir: &Path,
    jailer: &JailerConfig,
    tenant: Option<&str>,
) -> Result<(u32, u32)> {
    let (Some(start), Some(len)) = (jailer.uid_range_start, jailer.uid_range_len) else {
        return Ok((jailer.uid, jailer.gid));
    };
    if len == 0 {
        return Ok((jailer.uid, jailer.gid));
    }
    let Some(tenant) = tenant.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((jailer.uid, jailer.gid));
    };
    fs::create_dir_all(state_dir).context("creating jailer uid state directory")?;
    let lock_path = state_dir.join("jailer-uids.lock");
    let path = state_dir.join("jailer-uids.json");
    let lock_file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .context("opening jailer uid lock")?;
    // SAFETY: exclusive flock released when `lock_file` is dropped.
    use std::os::unix::io::AsRawFd;
    if unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX) } != 0 {
        anyhow::bail!(
            "locking jailer uid assignments: {}",
            std::io::Error::last_os_error()
        );
    }
    let mut map: std::collections::BTreeMap<String, u32> = if path.exists() {
        let raw = fs::read_to_string(&path).context("reading jailer uid assignments")?;
        if raw.trim().is_empty() {
            std::collections::BTreeMap::new()
        } else {
            serde_json::from_str(&raw).context("parsing jailer uid assignments")?
        }
    } else {
        std::collections::BTreeMap::new()
    };
    if let Some(uid) = map.get(tenant) {
        return Ok((*uid, jailer.gid));
    }
    let end = start.saturating_add(len);
    let uid = (start..end)
        .find(|candidate| !map.values().any(|used| used == candidate))
        .with_context(|| {
            format!("jailer uid range {start}..{end} is exhausted; refusing to alias tenants")
        })?;
    map.insert(tenant.to_string(), uid);
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&map)?).context("writing jailer uid assignments")?;
    fs::rename(&tmp, &path).context("renaming jailer uid assignments")?;
    Ok((uid, jailer.gid))
}

/// TLS termination for `fluxctl serve`. When `cert` + `key` are set the API
/// listens with HTTPS. When `client_ca` is also set, clients must present a
/// certificate signed by that CA (mTLS). Bearer tokens / OIDC still apply.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TlsConfig {
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    /// PEM CA bundle; when set, require and verify client certificates.
    pub client_ca: Option<PathBuf>,
    /// Trust the `X-Client-Cert-CN` / `-Role` / `-Tenant` request headers as the client's identity.
    /// Off by default: a client can send those headers itself. Enable only when a reverse proxy
    /// that verifies the client certificate (and overwrites these headers) is the sole way to
    /// reach the daemon. Never consulted for a connection on which this process terminated mTLS:
    /// that identity always comes from the verified certificate.
    pub trust_proxy_headers: bool,
}

impl TlsConfig {
    pub fn enabled(&self) -> bool {
        self.cert.is_some() && self.key.is_some()
    }

    pub fn mtls_enabled(&self) -> bool {
        self.enabled() && self.client_ca.is_some()
    }
}

/// REST API bearer-token auth, enforced by `fluxvm-api`'s auth middleware.
/// Empty `tokens` with `require` false keeps local-dev open (admin). When
/// `require` is true, or when listen is non-loopback and tokens are empty,
/// the API refuses to serve mutating routes without tokens (fail-closed).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthConfig {
    pub tokens: Vec<ApiToken>,
    /// When true, empty `tokens` is rejected at serve-time (and middleware
    /// returns 401). Defaults false for loopback ergonomics.
    pub require: bool,
    /// Per-token concurrent VM quota (None = unlimited). Checked at create.
    pub max_vms_per_token: Option<usize>,
    /// Per-token aggregate memory MiB quota.
    pub max_memory_mib_per_token: Option<u64>,
    /// Optional OIDC issuer URL. When set with `oidc_audience`, FluxVM
    /// accepts IdP-issued bearer JWTs validated via discovery + JWKS
    /// (in addition to static `[[auth.tokens]]`).
    #[serde(default)]
    pub oidc_issuer: Option<String>,
    #[serde(default)]
    pub oidc_audience: Option<String>,
    /// Opt-in REST API request rate limit: average requests/second allowed
    /// per caller before `fluxvm-api` starts returning 429. Both this and
    /// `rate_limit_burst` must be set together (validated at serve-time) --
    /// `None` (the default) means no rate limiting at all, byte-for-byte
    /// the behavior before this existed. Keyed by authenticated token/OIDC
    /// actor name when the request carries one, falling back to remote IP
    /// for an anonymous caller on a loopback listener with no credentials
    /// configured -- see `fluxvm-api`'s `rate_limit_middleware`.
    #[serde(default)]
    pub rate_limit_rps: Option<f64>,
    /// Burst size (tokens) paired with `rate_limit_rps` -- a caller can
    /// spend up to this many requests instantly before the average-rate
    /// limit starts throttling them.
    #[serde(default)]
    pub rate_limit_burst: Option<u32>,
    /// Step-up TOTP requirements, keyed by `[[auth.tokens]]` `name`. Kept
    /// apart from `ApiToken` so the TOTP secret lives in its own file and
    /// token entries keep their shape. Empty (the default) = no MFA.
    #[serde(default)]
    pub mfa: Vec<MfaRule>,
    /// Username/password logins for Studio (`[[auth.users]]`): a name, a role and an argon2id hash. Never a
    /// plaintext password. Managed with `fluxctl user add|list|remove|passwd`.
    #[serde(default)]
    pub users: Vec<AuthUser>,
    /// A separate file holding more `[[users]]` entries (mode 0600; `fluxctl user` writes here, and the daemon
    /// notices changes without a restart). Merged with `[[auth.users]]`.
    #[serde(default)]
    pub users_file: Option<PathBuf>,
    /// Set when a reverse proxy or gateway in front terminates TLS and is the only way to reach the daemon. Session
    /// cookies then carry `Secure`, `X-Forwarded-For` (last entry) names the client and `X-Forwarded-Proto: https`
    /// is required to log in. Without it, password login needs the daemon's own TLS or a loopback listener.
    #[serde(default, alias = "behind_tls_proxy")]
    pub trusted_proxy: bool,
    /// A Studio session ends after this many minutes without a request (default 240, i.e. 4 hours; minimum 1).
    #[serde(default)]
    pub session_idle_minutes: Option<u64>,
    /// A Studio session ends this many hours after sign-in whatever its activity (default 24; minimum 1).
    #[serde(default)]
    pub session_max_hours: Option<u64>,
    /// Keep the session signing key and open sessions in `<state_dir>/studio-sessions.json` (mode 0600) so a daemon
    /// restart does not sign people out (default true). `false` keeps them in memory only.
    #[serde(default)]
    pub persist_sessions: Option<bool>,
    /// Failed sign-ins for one user name (or four times as many from one client address) before a lockout
    /// (default 5).
    #[serde(default)]
    pub login_max_failures: Option<u32>,
    /// First lockout length in seconds; it doubles on each repeat, up to one hour (default 300).
    #[serde(default)]
    pub login_lockout_seconds: Option<u64>,
}

/// One Studio login. `password_hash` is an argon2id PHC string.
#[derive(Clone, Serialize, Deserialize)]
pub struct AuthUser {
    pub name: String,
    pub role: Role,
    pub password_hash: String,
    /// Like `[[auth.tokens]]` `tenant`: VMs this user creates inherit it, and the user only sees that tenant's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
}

impl std::fmt::Debug for AuthUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AuthUser")
            .field("name", &self.name)
            .field("role", &self.role)
            .field("tenant", &self.tenant)
            .finish_non_exhaustive()
    }
}

/// Step-up second factor for one named static API token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MfaRule {
    /// `[[auth.tokens]]` `name` this rule applies to.
    pub token: String,
    /// File holding the base32 TOTP secret (RFC 6238, SHA-1, 6 digits, 30 s).
    /// Never inline the secret in the main config.
    pub totp_secret_file: String,
    /// Which requests need a code in `X-Fluxvm-Totp`.
    #[serde(default)]
    pub require: MfaScope,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum MfaScope {
    /// Only guest command execution (`/agent`, `/qga/exec`).
    #[default]
    Exec,
    /// Exec plus every mutating request (anything but GET/HEAD).
    Write,
}

impl AuthConfig {
    pub fn mfa_rule(&self, token_name: &str) -> Option<&MfaRule> {
        self.mfa.iter().find(|r| r.token == token_name)
    }

    /// OIDC JWT path is enabled when both issuer and audience are set.
    pub fn oidc_enabled(&self) -> bool {
        self.oidc_issuer.as_ref().is_some_and(|s| !s.is_empty())
            && self.oidc_audience.as_ref().is_some_and(|s| !s.is_empty())
    }

    /// Rate limiting is enabled only when both `rate_limit_rps` and
    /// `rate_limit_burst` are set to a positive value -- mirrors
    /// `oidc_enabled`'s "both fields or neither" shape. Returns the
    /// resolved `(rps, burst)` pair when enabled.
    pub fn rate_limit_enabled(&self) -> Option<(f64, u32)> {
        match (self.rate_limit_rps, self.rate_limit_burst) {
            (Some(rps), Some(burst)) if rps > 0.0 && burst > 0 => Some((rps, burst)),
            _ => None,
        }
    }

    /// Fail closed when explicitly required, or when binding off-loopback
    /// with no tokens / OIDC configured.
    pub fn must_authenticate(&self, listen: &str) -> bool {
        if self.require || self.oidc_enabled() {
            return true;
        }
        if !self.has_credentials() && !is_loopback_listen(listen) {
            return true;
        }
        self.has_credentials()
    }

    /// True when some credential path is configured (static tokens, Studio users and/or OIDC).
    pub fn has_credentials(&self) -> bool {
        !self.tokens.is_empty() || !self.users.is_empty() || self.oidc_enabled()
    }

    /// True when Studio username/password login is on.
    pub fn login_enabled(&self) -> bool {
        !self.users.is_empty()
    }

    /// True when password login is set up, even if nobody has been added yet (`users_file` is named).
    pub fn login_configured(&self) -> bool {
        self.login_enabled() || self.users_file.is_some()
    }

    /// Whether session cookies must carry `Secure`: the daemon terminates TLS itself, or a trusted proxy does.
    pub fn secure_cookies(&self, tls: &TlsConfig) -> bool {
        tls.enabled() || self.trusted_proxy
    }

    /// Refusals that apply to how the daemon is exposed. `Err` carries the message `fluxctl serve` prints.
    pub fn exposure_check(&self, listen: &str, tls: &TlsConfig) -> Result<(), String> {
        let loopback = is_loopback_listen(listen);
        if !loopback && !self.has_credentials() {
            let none_yet = if self.users_file.is_some() {
                " (auth.users_file is set but holds no users yet: run `fluxctl user add NAME --role admin` on this host)"
            } else {
                ""
            };
            return Err(format!(
                "refusing to start: listen = {listen} is not loopback and no authentication is configured{none_yet}. Add an \
                 [[auth.tokens]] entry (API/CLI) and/or a Studio user (`fluxctl user add NAME`), set \
                 auth.oidc_issuer + oidc_audience, or listen on 127.0.0.1 and put a reverse proxy in front \
                 (docs/public-access.md)"
            ));
        }
        if self.login_configured() && !loopback && !tls.enabled() && !self.trusted_proxy {
            return Err(format!(
                "refusing to enable password login: listen = {listen} is not loopback and the connection would be \
                 plain HTTP, so passwords and session cookies would cross the network in the clear. Either set \
                 [tls] cert and key so this daemon terminates TLS, or put a TLS-terminating proxy or gateway in \
                 front and set auth.trusted_proxy = true (docs/public-access.md), or remove the [[auth.users]] \
                 and use bearer tokens only"
            ));
        }
        for u in &self.users {
            if u.name.trim().is_empty() {
                return Err("an [[auth.users]] entry has an empty name".into());
            }
            if let Err(e) = crate::passwd::check_hash_format(&u.password_hash) {
                return Err(format!(
                    "auth.users {:?}: password_hash is not usable ({e}). Make it with `fluxctl user add` or \
                     `fluxctl user passwd`; a plaintext password is never accepted",
                    u.name
                ));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for u in &self.users {
            if !seen.insert(u.name.to_lowercase()) {
                return Err(format!("auth.users has {:?} more than once", u.name));
            }
        }
        Ok(())
    }
}

pub fn is_loopback_listen(listen: &str) -> bool {
    listen.starts_with("127.0.0.1:")
        || listen.starts_with("localhost:")
        || listen.starts_with("[::1]:")
        || listen == "127.0.0.1"
        || listen == "localhost"
        || listen == "::1"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApiToken {
    pub token: String,
    pub role: Role,
    #[serde(default)]
    pub name: Option<String>,
    /// When set, VMs created with this token inherit this tenant unless the
    /// request already specified one.
    #[serde(default)]
    pub tenant: Option<String>,
}

/// `Admin` can do anything (create/stop/pause/resume/exec/delete/build
/// images). `ReadOnly` can only list/get VMs — a valid token of either role
/// is enough to satisfy `/metrics`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Admin,
    ReadOnly,
}

/// Constant-time comparison so a mismatched API token can't be brute-forced
/// via response-time measurement.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Admission limits enforced by `fluxvm_scheduler::validate_policy` before
/// a VM is created. Every field defaults to unrestricted (`None`), so an
/// operator opts in to only the limits they want by setting them in
/// `[policy]` — an empty/absent `[policy]` table behaves exactly like the
/// pre-policy MVP.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Policy {
    pub max_vcpus: Option<u8>,
    pub max_memory_mib: Option<u64>,
    pub max_disk_gib: Option<u64>,
    /// If set, every request must specify a `ttl_seconds` at or below this
    /// value — an unbounded (`ttl_seconds: null`) VM is rejected too, since
    /// the whole point of a TTL cap is that nothing can run forever.
    pub max_ttl_seconds: Option<u64>,
    /// If set, only these backends may be used (checked against the
    /// already-resolved backend, so `"auto"` is checked as whatever it
    /// resolved to, not as `"auto"` itself).
    pub allowed_backends: Option<Vec<BackendKind>>,
    /// If set, the request's `image` must be underneath one of these
    /// directories. The check canonicalizes existing path components, so a
    /// symlink that escapes the directory is rejected. It runs on create
    /// only.
    pub allowed_image_dirs: Option<Vec<PathBuf>>,
    /// When true, create accepts only a catalog name whose signature
    /// verifies against `[[catalog.trusted_signers]]`. Default false, so
    /// existing literal image paths keep working.
    #[serde(default)]
    pub require_catalog_names: bool,
    /// Optional host-wide vCPU cap, summed from the quota ledger. Unset
    /// means unrestricted.
    #[serde(default)]
    pub max_vcpus_host: Option<u32>,
    /// Optional host-wide memory cap in MiB. Unset means unrestricted.
    #[serde(default)]
    pub max_memory_mib_host: Option<u64>,
    /// If set, only these network modes are admitted (`none`, `user`,
    /// `tap`, `macvtap`).
    pub allowed_network_modes: Option<Vec<String>>,
    /// When false (default), non-empty `extra_args` is rejected.
    #[serde(default)]
    pub allow_extra_args: bool,
    /// Applied at cgroup attach for every backend: set `cpu.max` to this
    /// percent of one host CPU (see `CpuMax::from_percent`). `None` =
    /// leave cpu.max unlimited (operator can still PATCH resources later).
    #[serde(default)]
    pub default_cpu_quota_percent: Option<u8>,
    /// When true, set `memory.max` to the guest's `memory_mib` in bytes at
    /// cgroup attach so host overcommit is explicit. Default false keeps
    /// today's unlimited memory.max (cgroup still tracks usage).
    #[serde(default)]
    pub memory_max_equals_guest: bool,
    /// Per-tenant aggregate caps, keyed by `CreateVmRequest.tenant` --
    /// `[[policy.tenants]]`, the same array-of-tables-with-a-keying-field
    /// shape `[[auth.tokens]]` already uses (`ApiToken.tenant`), rather
    /// than a `HashMap<String, _>`-keyed TOML table, which has no
    /// precedent elsewhere in this config. Unlike the rest of `Policy`
    /// above (all per-request-only checks against one incoming request in
    /// isolation), these are aggregate: summed across every existing VM
    /// already belonging to that tenant plus the incoming request. A
    /// tenant with no matching entry here is unrestricted by this
    /// mechanism (still subject to every global `Policy` field above,
    /// unchanged).
    #[serde(default)]
    pub tenants: Vec<TenantPolicy>,
    /// If set, `MigrationReceiverRequest.listen_host` must be one of these
    /// literal addresses (after empty → `0.0.0.0` defaulting). Unset means
    /// any listen host is allowed.
    #[serde(default)]
    pub allowed_migration_bind_addresses: Option<Vec<String>>,
    /// If set, each path in a `MigrationTlsSpec` must sit under one of these
    /// directories (same path-prefix semantics as `allowed_image_dirs`).
    #[serde(default)]
    pub allowed_migration_tls_dirs: Option<Vec<PathBuf>>,
    /// Pressure-aware admission (all default off). Refuse a create when the
    /// host would be left with less than this much `MemAvailable` (MiB) after
    /// the new VM's memory is counted. See `pressure_admission`.
    #[serde(default)]
    pub min_host_mem_available_mib: Option<u64>,
    /// Refuse a create while memory PSI `some avg10` (percent) is above this.
    #[serde(default)]
    pub max_host_mem_psi_some_avg10: Option<f64>,
    /// Refuse a create while memory PSI `full avg10` (percent) is above this.
    #[serde(default)]
    pub max_host_mem_psi_full_avg10: Option<f64>,
    /// Refuse a create while the host's memory-pressure level is at or above
    /// this (`"warn"` or `"critical"`). macOS only; Linux has no such level.
    #[serde(default)]
    pub deny_host_pressure_level: Option<crate::pressure_admission::PressureLevel>,
    /// How long a create may wait for pressure to clear before it is refused.
    /// 0 (default) refuses immediately.
    #[serde(default)]
    pub pressure_defer_secs: u64,
}

/// One tenant's aggregate admission caps -- see `Policy::tenants`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TenantPolicy {
    /// Matched against `CreateVmRequest.tenant` (already authoritative by
    /// the time `fluxvm-scheduler` sees it -- resolved once, at request
    /// entry, from `[[auth.tokens]]`'s own `tenant` field or an OIDC
    /// claim; see `fluxvm-api`'s `auth_middleware`/`create_vm`).
    pub tenant: String,
    /// Total vCPUs across every `Running`/`Creating`/etc. VM this tenant
    /// already owns, plus the incoming request's own `vcpus` -- rejected
    /// if that sum would exceed this.
    #[serde(default)]
    pub max_vcpus_total: Option<u32>,
    /// Same shape as `max_vcpus_total`, for `memory_mib`.
    #[serde(default)]
    pub max_memory_mib_total: Option<u64>,
    /// Maximum number of VMs (any status) this tenant may own at once.
    #[serde(default)]
    pub max_vms_total: Option<usize>,
}

impl Config {
    /// The guest kernel `backend` would boot, or why there is none. Only
    /// `firecracker` and `flux-vm` need one: they have no firmware to boot a disk.
    pub fn guest_kernel(
        &self,
        backend: crate::model::BackendKind,
        requested: Option<&Path>,
    ) -> std::result::Result<PathBuf, String> {
        use crate::model::BackendKind;
        let (name, settings) = match backend {
            BackendKind::FluxVm => ("flux-vm", "fluxvm_kernel or firecracker_kernel"),
            _ => ("firecracker", "firecracker_kernel"),
        };
        let configured = match backend {
            BackendKind::FluxVm => self
                .fluxvm_kernel
                .as_deref()
                .or(self.firecracker_kernel.as_deref()),
            _ => self.firecracker_kernel.as_deref(),
        };
        let fix = format!(
            "set {settings} in the FluxVM config to an uncompressed vmlinux (`sudo fluxctl kernel fetch` downloads a pinned, SHA-256-verified one; `sudo scripts/install-guest-kernel.sh` does the same from a checkout) and restart FluxVM, send `kernel` in the request, or use backend qemu"
        );
        match requested.or(configured) {
            None => Err(format!(
                "backend {name} needs a guest kernel and none is configured: {fix}"
            )),
            Some(k) if !k.is_file() => Err(format!(
                "backend {name} needs a guest kernel and {} is not a file: {fix}",
                k.display()
            )),
            Some(k) => Ok(k.to_path_buf()),
        }
    }

    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut cfg = match path {
            None => Self::default(),
            Some(path) => {
                let raw = fs::read_to_string(path)
                    .with_context(|| format!("reading config {}", path.display()))?;
                toml::from_str(&raw)
                    .with_context(|| format!("parsing config {}", path.display()))?
            }
        };
        if let Some(f) = cfg.auth.users_file.clone() {
            let f = match path.and_then(Path::parent) {
                Some(dir) if f.is_relative() => dir.join(f),
                _ => f,
            };
            cfg.auth.users_file = Some(f.clone());
            for u in crate::users::load(&f)? {
                cfg.auth
                    .users
                    .retain(|e| !e.name.eq_ignore_ascii_case(&u.name));
                cfg.auth.users.push(u);
            }
        }
        // A release package carries its eBPF objects in `lib/bpf` beside `bin`.
        if let Some(packaged) = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("lib/bpf")))
        {
            cfg.use_packaged_bpf(Path::new(SYSTEM_BPF_DIR), &packaged);
        }
        cfg.use_default_kernel(Path::new(DEFAULT_GUEST_KERNEL));
        Ok(cfg)
    }

    /// When `firecracker_kernel` is not set and `default` is a file, use it: `fluxctl kernel fetch` and
    /// `scripts/install-guest-kernel.sh` install there, so a fetched kernel works without editing the config. A kernel
    /// the operator named (even a missing one) is never replaced.
    fn use_default_kernel(&mut self, default: &Path) {
        if self.firecracker_kernel.is_none() && default.is_file() {
            self.firecracker_kernel = Some(default.to_path_buf());
        }
    }

    /// Points each eBPF object that is expected in `system` but is not there at the copy in `packaged`, if that has one.
    /// A path the operator set elsewhere, and a system copy that exists, are left alone.
    fn use_packaged_bpf(&mut self, system: &Path, packaged: &Path) {
        let dp = &mut self.sandbox.dataplane;
        for object in [
            &mut dp.bpf_object,
            &mut dp.service.xdp_object,
            &mut dp.service.connect_object,
            &mut dp.xdp.bpf_object,
        ] {
            if object.parent() != Some(system) || object.exists() {
                continue;
            }
            if let Some(found) = object.file_name().map(|n| packaged.join(n))
                && found.exists()
            {
                *object = found;
            }
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(&self.state_dir)
            .map_err(|e| dir_error("state_dir", &self.state_dir, e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.run_dir)
                .map_err(|e| dir_error("run_dir", &self.run_dir, e))?;
        }
        #[cfg(not(unix))]
        fs::create_dir_all(&self.run_dir).map_err(|e| dir_error("run_dir", &self.run_dir, e))?;
        Ok(())
    }

    /// True when Firecracker must run under jailer: explicit `[jailer]
    /// enforce`, or production-shaped `auth.require` on a non-loopback
    /// listen (Firecracker's "jailer only in production" rule).
    pub fn jailer_required(&self) -> bool {
        self.jailer.enforce || (self.auth.require && !is_loopback_listen(&self.listen))
    }
}

/// Where a system install keeps the eBPF objects (the defaults name files in it).
/// Where `fluxctl kernel fetch` and `scripts/install-guest-kernel.sh` put the guest kernel (a symlink to the pinned file).
pub const DEFAULT_GUEST_KERNEL: &str = "/var/lib/fluxvm/kernels/vmlinux";

const SYSTEM_BPF_DIR: &str = "/usr/lib/fluxvm/bpf";

/// The error for a directory the daemon cannot create. The defaults (`/var/lib/fluxvm`, `/run/fluxvm`) belong to root, so a
/// bare "Permission denied (os error 13)" is what a normal user saw; this names the directory and the two ways out.
fn dir_error(key: &str, path: &Path, e: std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::PermissionDenied {
        anyhow::anyhow!(
            "cannot create {key} {}: permission denied. The daemon's default directories belong to root: run it as root (`sudo fluxctl serve`, or the systemd service), or put `state_dir` and `run_dir` in a config file under a folder you own and start it with `fluxctl --config FILE serve`",
            path.display()
        )
    } else {
        anyhow::anyhow!("cannot create {key} {}: {e}", path.display())
    }
}

#[cfg(all(test, unix))]
mod ensure_dirs_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn a_directory_that_cannot_be_created_is_named_with_the_way_out() {
        let d = tempfile::tempdir().unwrap();
        let ro = d.path().join("ro");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
        let cfg = Config {
            state_dir: ro.join("state"),
            run_dir: d.path().join("run"),
            ..Config::default()
        };
        match cfg.ensure_dirs() {
            // Running as root: nothing is refused, so there is no message to check.
            Ok(()) => {}
            Err(e) => {
                let m = e.to_string();
                assert!(m.contains("state_dir") && m.contains("ro/state"), "{m}");
                assert!(m.contains("--config") && m.contains("sudo"), "{m}");
            }
        }
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn other_errors_keep_their_own_text_with_the_path() {
        let e = dir_error(
            "run_dir",
            Path::new("/x/y"),
            std::io::Error::other("disk on fire"),
        );
        let m = e.to_string();
        assert!(
            m.contains("/x/y") && m.contains("disk on fire") && !m.contains("sudo"),
            "{m}"
        );
    }
}

#[cfg(test)]
mod packaged_bpf_tests {
    use super::*;

    #[test]
    fn packaged_bpf_objects_are_used_only_when_the_system_has_none() {
        let d = tempfile::tempdir().unwrap();
        let (system, packaged) = (d.path().join("system"), d.path().join("package"));
        std::fs::create_dir_all(&system).unwrap();
        std::fs::create_dir_all(&packaged).unwrap();
        for f in ["tc.o", "xdp.o", "svc.o"] {
            std::fs::write(packaged.join(f), "").unwrap();
        }
        std::fs::write(system.join("xdp.o"), "").unwrap();
        let mut cfg = Config::default();
        cfg.sandbox.dataplane.bpf_object = system.join("tc.o");
        cfg.sandbox.dataplane.xdp.bpf_object = system.join("xdp.o");
        cfg.sandbox.dataplane.service.xdp_object = d.path().join("mine/svc.o");
        cfg.sandbox.dataplane.service.connect_object = system.join("absent.o");
        cfg.use_packaged_bpf(&system, &packaged);
        let dp = &cfg.sandbox.dataplane;
        assert_eq!(dp.bpf_object, packaged.join("tc.o"));
        assert_eq!(dp.xdp.bpf_object, system.join("xdp.o"));
        assert_eq!(dp.service.xdp_object, d.path().join("mine/svc.o"));
        assert_eq!(dp.service.connect_object, system.join("absent.o"));
    }
}

#[cfg(test)]
mod docker_sock_tests {
    use super::*;

    #[test]
    fn resolves_run_dir_placeholder() {
        let cfg = Config {
            run_dir: PathBuf::from("/tmp/fluxvm-run-test"),
            docker_sock: "{run_dir}/docker.sock".into(),
            ..Config::default()
        };
        assert_eq!(
            cfg.docker_sock_path().as_deref(),
            Some(Path::new("/tmp/fluxvm-run-test/docker.sock"))
        );
    }

    #[test]
    fn empty_disables_shim() {
        let mut cfg = Config::default();
        cfg.docker_sock.clear();
        assert!(cfg.docker_sock_path().is_none());
    }
}

#[cfg(test)]
mod jailer_required_tests {
    use super::*;

    #[test]
    fn default_lab_does_not_require_jailer() {
        let cfg = Config::default();
        assert!(!cfg.jailer_required());
    }

    #[test]
    fn enforce_flag_requires_jailer() {
        let mut cfg = Config::default();
        cfg.jailer.enforce = true;
        assert!(cfg.jailer_required());
    }

    #[test]
    fn auth_require_on_non_loopback_requires_jailer() {
        let mut cfg = Config::default();
        cfg.auth.require = true;
        cfg.listen = "0.0.0.0:7788".into();
        assert!(cfg.jailer_required());
    }

    #[test]
    fn auth_require_on_loopback_does_not_require_jailer() {
        let mut cfg = Config::default();
        cfg.auth.require = true;
        cfg.listen = "127.0.0.1:7788".into();
        assert!(!cfg.jailer_required());
    }

    #[test]
    fn tenant_jailer_uids_are_stable_and_distinct() {
        let dir = std::env::temp_dir().join(format!("fluxvm-jailer-uids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut jailer = JailerConfig::default();
        assert_eq!(
            assign_tenant_uid(&dir, &jailer, Some("acme")).unwrap(),
            (123, 100)
        );
        jailer.uid_range_start = Some(2000);
        jailer.uid_range_len = Some(2);
        let a = assign_tenant_uid(&dir, &jailer, Some("acme")).unwrap();
        let b = assign_tenant_uid(&dir, &jailer, Some("other")).unwrap();
        assert_eq!(a, assign_tenant_uid(&dir, &jailer, Some("acme")).unwrap());
        assert_ne!(a.0, b.0);
        assert_eq!(a.1, 100);
        assert_eq!(b.1, 100);
        assert!((2000..2002).contains(&a.0));
        assert!((2000..2002).contains(&b.0));
        assert!(assign_tenant_uid(&dir, &jailer, Some("third")).is_err());
        assert_eq!(assign_tenant_uid(&dir, &jailer, None).unwrap(), (123, 100));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod migration_policy_tests {
    use super::*;

    #[test]
    fn policy_migration_tls_fields_default_none() {
        let policy: Policy = toml::from_str("").unwrap();
        assert!(policy.allowed_migration_bind_addresses.is_none());
        assert!(policy.allowed_migration_tls_dirs.is_none());
    }

    #[test]
    fn policy_migration_tls_fields_round_trip() {
        let policy: Policy = toml::from_str(
            r#"
allowed_migration_bind_addresses = ["10.0.0.5", "0.0.0.0"]
allowed_migration_tls_dirs = ["/etc/fluxvm/tls"]
"#,
        )
        .unwrap();
        assert_eq!(
            policy.allowed_migration_bind_addresses,
            Some(vec!["10.0.0.5".into(), "0.0.0.0".into()])
        );
        assert_eq!(
            policy.allowed_migration_tls_dirs,
            Some(vec![PathBuf::from("/etc/fluxvm/tls")])
        );
    }

    #[test]
    fn config_without_policy_table_parses_migration_fields_none() {
        let raw = "listen = \"127.0.0.1:7788\"\nstate_dir = \"/var/lib/fluxvm\"\n";
        let config: Config = toml::from_str(raw).unwrap();
        assert!(config.policy.allowed_migration_bind_addresses.is_none());
        assert!(config.policy.allowed_migration_tls_dirs.is_none());
    }
}

#[cfg(test)]
mod primary_dataplane_tests {
    use super::*;

    #[test]
    fn omitted_dataplane_requires_native_ebpf() {
        for raw in [
            "",
            "[sandbox]",
            "[sandbox.dataplane]",
            "[sandbox.dataplane]\nsample_rate = 100",
        ] {
            let cfg: Config = toml::from_str(raw).unwrap();
            assert_eq!(cfg.sandbox.dataplane.mode, DataplaneMode::Ebpf);
            assert!(cfg.sandbox.dataplane.required);
            assert!(cfg.sandbox.dataplane.default_allow);
        }
        assert_eq!(DataplaneMode::default(), DataplaneMode::Ebpf);
    }

    #[test]
    fn compatibility_and_lab_modes_remain_explicit() {
        let legacy: Config = toml::from_str("[sandbox.dataplane]\nmode = \"legacy\"").unwrap();
        assert_eq!(legacy.sandbox.dataplane.mode, DataplaneMode::Legacy);
        let lab: Config = toml::from_str("[sandbox.dataplane]\nrequired = false").unwrap();
        assert_eq!(lab.sandbox.dataplane.mode, DataplaneMode::Ebpf);
        assert!(!lab.sandbox.dataplane.required);
        let cilium: Config = toml::from_str("[sandbox.dataplane]\nmode = \"cilium\"").unwrap();
        assert_eq!(cilium.sandbox.dataplane.mode, DataplaneMode::Cilium);
        assert!(cilium.sandbox.dataplane.required);
    }
}

#[cfg(test)]
mod netobs_config_tests {
    use super::NetobsConfig;

    #[test]
    fn env_can_only_switch_observability_off() {
        let on = NetobsConfig::default();
        assert!(on.enabled_with_env(None));
        assert!(on.enabled_with_env(Some("1")));
        assert!(!on.enabled_with_env(Some("0")));
        assert!(!on.enabled_with_env(Some(" Off ")));
        let off = NetobsConfig {
            enabled: false,
            ..Default::default()
        };
        assert!(!off.enabled_with_env(Some("1")));
    }
}

#[cfg(test)]
mod auth_exposure_tests {
    use super::*;

    fn auth(toml_src: &str) -> AuthConfig {
        toml::from_str::<Config>(toml_src).unwrap().auth
    }
    fn hash() -> String {
        crate::passwd::hash_password("a long enough password").unwrap()
    }
    fn user_cfg(extra: &str) -> AuthConfig {
        auth(&format!(
            "[auth]\n{extra}\n[[auth.users]]\nname = \"alice\"\nrole = \"admin\"\npassword_hash = \"{}\"\n",
            hash()
        ))
    }

    #[test]
    fn beyond_loopback_without_any_credential_refuses_to_start() {
        let a = auth("");
        assert!(
            a.exposure_check("127.0.0.1:7788", &TlsConfig::default())
                .is_ok()
        );
        let e = a
            .exposure_check("0.0.0.0:7788", &TlsConfig::default())
            .unwrap_err();
        assert!(
            e.contains("refusing to start") && e.contains("no authentication"),
            "{e}"
        );
    }

    #[test]
    fn password_login_over_plain_http_beyond_loopback_is_refused() {
        let a = user_cfg("");
        let e = a
            .exposure_check("10.0.0.5:7788", &TlsConfig::default())
            .unwrap_err();
        assert!(
            e.contains("refusing to enable password login") && e.contains("trusted_proxy"),
            "{e}"
        );
        // Loopback plain HTTP is fine (local use), as is a proxy flag or the daemon's own TLS.
        assert!(
            a.exposure_check("127.0.0.1:7788", &TlsConfig::default())
                .is_ok()
        );
        assert!(
            user_cfg("trusted_proxy = true")
                .exposure_check("10.0.0.5:7788", &TlsConfig::default())
                .is_ok()
        );
        assert!(user_cfg("behind_tls_proxy = true").trusted_proxy);
        let tls = TlsConfig {
            cert: Some("c".into()),
            key: Some("k".into()),
            ..Default::default()
        };
        assert!(a.exposure_check("10.0.0.5:7788", &tls).is_ok());
        assert!(a.secure_cookies(&tls) && !a.secure_cookies(&TlsConfig::default()));
    }

    #[test]
    fn a_plaintext_or_non_argon2id_hash_and_duplicates_are_refused_without_echoing_them() {
        let a = auth(
            "[[auth.users]]\nname = \"bob\"\nrole = \"admin\"\npassword_hash = \"hunter2hunter2\"\n",
        );
        let e = a
            .exposure_check("127.0.0.1:7788", &TlsConfig::default())
            .unwrap_err();
        assert!(e.contains("bob") && !e.contains("hunter2hunter2"), "{e}");
        let h = hash();
        let dup = auth(&format!(
            "[[auth.users]]\nname = \"a\"\nrole = \"admin\"\npassword_hash = \"{h}\"\n[[auth.users]]\nname = \"A\"\nrole = \"admin\"\npassword_hash = \"{h}\"\n"
        ));
        assert!(
            dup.exposure_check("127.0.0.1:7788", &TlsConfig::default())
                .unwrap_err()
                .contains("more than once")
        );
    }

    #[test]
    fn a_named_but_empty_users_file_explains_itself_beyond_loopback() {
        let a = auth("[auth]\nusers_file = \"/etc/fluxvm-users.toml\"\n");
        assert!(a.login_configured() && !a.login_enabled());
        let e = a
            .exposure_check("0.0.0.0:7788", &TlsConfig::default())
            .unwrap_err();
        assert!(e.contains("fluxctl user add NAME --role admin"), "{e}");
        assert!(
            a.exposure_check("127.0.0.1:7788", &TlsConfig::default())
                .is_ok()
        );
    }

    #[test]
    fn users_count_as_credentials_and_debug_hides_the_hash() {
        let a = user_cfg("");
        assert!(a.has_credentials() && a.must_authenticate("127.0.0.1:7788"));
        assert!(!format!("{a:?}").contains("argon2id"));
    }
}

#[cfg(test)]
mod default_kernel_tests {
    use super::*;

    #[test]
    fn a_kernel_at_the_default_path_is_used_when_none_is_configured() {
        let d = tempfile::tempdir().unwrap();
        let k = d.path().join("vmlinux");
        let mut c = Config::default();
        c.use_default_kernel(&k);
        assert!(c.firecracker_kernel.is_none(), "no file, nothing to use");
        std::fs::write(&k, b"k").unwrap();
        c.use_default_kernel(&k);
        assert_eq!(c.firecracker_kernel.as_deref(), Some(k.as_path()));
    }

    #[test]
    fn a_kernel_the_operator_named_is_never_replaced() {
        let d = tempfile::tempdir().unwrap();
        let k = d.path().join("vmlinux");
        std::fs::write(&k, b"k").unwrap();
        let mut c = Config {
            firecracker_kernel: Some("/operator/missing".into()),
            ..Config::default()
        };
        c.use_default_kernel(&k);
        assert_eq!(
            c.firecracker_kernel.as_deref(),
            Some(Path::new("/operator/missing"))
        );
    }

    #[test]
    fn the_refusal_names_the_fetch_command() {
        let e = Config::default()
            .guest_kernel(crate::model::BackendKind::Firecracker, None)
            .unwrap_err();
        assert!(e.contains("fluxctl kernel fetch"), "{e}");
    }
}
