// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube apple`: a persistent ARM64 Linux guest (Apple Virtualization) running k3s, one VM per node, driven from
//! the Mac. Unlike `kube up`, which provisions everything through cloud-init and the installer script, this workflow
//! installs a *checksum-verified* k3s binary over a ssh connection whose host key was pinned before the guest booted, keeps a
//! journal of what it created (so an interrupted run can be repaired from the VMs' ownership labels), and never prints
//! or passes the cluster token on a command line. See `docs/apple-k3s.md`.

mod agent;
// Not wired to a command yet; only its tests use it.
#[allow(dead_code)]
mod distro;
mod doctor;
mod extras;
pub(crate) mod gateway_choice;
mod gitops;
mod ha;
mod ha_model;
pub(crate) mod host;
mod kubeza;
pub(crate) mod lifecycle;
pub(crate) mod model;
mod netpol;
mod ops;
pub(crate) mod pins;
pub(crate) mod platform;
mod platform_cmd;
mod recipes;
mod restore_all;
pub(crate) mod script;
mod script_ha;
mod suc;
#[cfg(test)]
mod tests;
pub(crate) mod up_glue;

#[cfg(test)]
mod tests_backend {
    use super::*;

    #[test]
    fn the_forwarder_is_told_where_the_vms_are() {
        assert!(vm_source_env(None, None, None, None, None).is_empty());
        let env = vm_source_env(
            Some(Path::new("/tmp/f.toml")),
            None,
            Some("http://h:1"),
            None,
            Some("lab"),
        );
        let names: Vec<_> = env.iter().map(|(k, _)| *k).collect();
        assert_eq!(names, ["FLUXVM_CONFIG", "FLUXVM_URL", "FLUXCTL_CONTEXT"]);
    }

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_old_name_is_noted_but_the_forwarder_and_the_new_name_are_not() {
        assert!(wants_deprecation_note(&a(&[
            "fluxctl", "kube", "apple", "list"
        ])));
        assert!(!wants_deprecation_note(&a(&[
            "fluxctl", "kube", "cluster", "list"
        ])));
        assert!(!wants_deprecation_note(&a(&[
            "fluxctl",
            "kube",
            "apple",
            "tunnel",
            "dev",
            "--foreground"
        ])));
    }
}

use crate::run::VmApi;
use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use lifecycle::Install;
use model::*;
pub use platform::PlatformArgs;
pub use platform_cmd::PlatformCommand;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Args, Debug, Clone)]
pub struct BinaryArgs {
    /// The official k3s release binary for the guests' architecture (`k3s-arm64` on a Mac, `k3s` on x86-64 Linux), downloaded on this host. Its SHA-256 is checked here and again in the guest.
    #[arg(long, value_name = "FILE")]
    binary: Option<PathBuf>,
    /// The binary's published SHA-256 (64 hexadecimal characters).
    #[arg(long, value_name = "HEX")]
    sha256: Option<String>,
    /// The release's `sha256sum-arm64.txt` (`sha256sum-amd64.txt` on x86-64 Linux); the entry named like the binary is used.
    #[arg(long, value_name = "FILE")]
    sha256_file: Option<PathBuf>,
    /// The image already has k3s and its systemd service; install nothing.
    #[arg(long, conflicts_with_all = ["binary", "sha256", "sha256_file"])]
    preinstalled: bool,
}

/// Where Zyvor Kubeza comes from, for a cluster created with `--distro kubeza`.
#[derive(Args, Debug, Clone)]
pub struct KubezaArgs {
    /// The unpacked Kubeza release bundle for the guests' architecture (zyvor-kubeza-1.0.0-linux-arm64 on a Mac,
    /// -linux-amd64 on x86-64 Linux). Its zkube binary is checked against a pinned SHA-256; nothing is downloaded.
    #[arg(long, value_name = "DIR", conflicts_with_all = ["binary", "sha256", "sha256_file", "preinstalled"])]
    kubeza_bundle: Option<PathBuf>,
    /// The published SHA-256 of the zkube binary in a bundle of another Kubeza release.
    #[arg(long, value_name = "HEX", requires = "kubeza_bundle")]
    zkube_sha256: Option<String>,
}

impl KubezaArgs {
    fn install(&self, guest_arch: &str) -> Result<Option<Install>> {
        let Some(dir) = &self.kubeza_bundle else {
            return Ok(None);
        };
        Ok(Some(Install::Kubeza(std::sync::Arc::new(
            kubeza::load_bundle(dir, guest_arch, self.zkube_sha256.as_deref())?,
        ))))
    }
}

#[derive(Args, Debug, Clone)]
pub struct VmArgs {
    #[arg(long, default_value_t = 2)]
    cpus: u8,
    #[arg(long, default_value_t = 4096)]
    memory_mib: u64,
    #[arg(long, default_value_t = 30)]
    disk_gib: u64,
    /// An ARM64 Linux image with systemd, cloud-init, sshd, sha256sum and passwordless sudo for the user.
    #[arg(long, default_value = "debian-13")]
    image: String,
    /// Login user in the guests (default: your user name).
    #[arg(long, short = 'l')]
    user: Option<String>,
}

impl VmArgs {
    fn params(&self) -> Params {
        Params {
            cpus: self.cpus,
            memory_mib: self.memory_mib,
            disk_gib: self.disk_gib,
            image: self.image.clone(),
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum PersistCommand {
    /// Write a canary into the datastore and the guest's disk and remember the boot id.
    Mark { name: String },
    /// After a stop/start: the guest rebooted and the canary is still there.
    Verify {
        name: String,
        /// Do not require a changed boot id (for a restart of the service only).
        #[arg(long)]
        allow_same_boot: bool,
    },
    /// mark, stop, start, verify, in one go.
    Cycle { name: String },
}

#[derive(Subcommand, Debug)]
pub enum SnapshotCommand {
    /// Take an etcd snapshot now (default name `fluxvm-<time>`; k3s appends the node and a timestamp).
    Save { name: String, label: Option<String> },
    /// List the snapshots on the server (k3s's own list, including scheduled ones).
    Ls { name: String },
    /// Delete one snapshot, by the name `ls` shows.
    Delete { name: String, snapshot: String },
    /// Keep the newest N snapshots whose name starts with PREFIX.
    Prune {
        name: String,
        #[arg(long, default_value = "on-demand")]
        prefix: String,
        #[arg(long, default_value_t = 5)]
        retention: u32,
    },
    /// Copy a snapshot and the token it needs to this Mac (private file plus .sha256); `restore FILE` accepts it.
    Pull {
        name: String,
        snapshot: String,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Restore a snapshot that is on the server (cluster-reset). Other servers must be wiped and rejoined.
    Restore {
        name: String,
        snapshot: String,
        #[arg(long)]
        yes: bool,
        /// Several servers: stop them all, restore on one, wipe the etcd data of the others and rejoin them one at a time.
        /// Without --yes it prints that plan. See docs/apple-k3s-platform.md.
        #[arg(long)]
        rejoin_servers: bool,
        /// With --rejoin-servers: the server whose disk holds the snapshot (default: the first).
        #[arg(long, requires = "rejoin_servers", value_name = "NODE")]
        from_node: Option<String>,
    },
    /// The scheduled snapshots: set the cron, retention, compression and an S3 target on every server (restarting them one
    /// at a time), show what they have, or go back to k3s's defaults. S3 keys come from a mode-600 file or the environment,
    /// never an argument, and travel to the servers on stdin.
    Schedule {
        name: String,
        /// Five cron fields, e.g. "0 */6 * * *".
        #[arg(long, default_value = "0 */12 * * *")]
        cron: String,
        /// Snapshots to keep (k3s prunes the rest, locally and in S3).
        #[arg(long, default_value_t = 5)]
        retention: u32,
        #[arg(long)]
        compress: bool,
        /// S3 endpoint HOST[:PORT], without a scheme. Turns S3 uploads on.
        #[arg(long, value_name = "HOST", requires = "s3_bucket")]
        s3_endpoint: Option<String>,
        #[arg(long, value_name = "BUCKET", requires = "s3_endpoint")]
        s3_bucket: Option<String>,
        #[arg(long)]
        s3_region: Option<String>,
        #[arg(long)]
        s3_folder: Option<String>,
        /// A file (mode 600) with `access_key=` and `secret_key=` lines. Without it AWS_ACCESS_KEY_ID and
        /// AWS_SECRET_ACCESS_KEY are read from the environment.
        #[arg(long, value_name = "FILE")]
        s3_credentials_file: Option<PathBuf>,
        /// Remove the schedule: back to k3s's defaults (every 12 hours, keep 5, local).
        #[arg(long, conflicts_with_all = ["show", "s3_endpoint"])]
        reset: bool,
        /// Show the servers' schedule and the age of their newest snapshot.
        #[arg(long)]
        show: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum TokenCommand {
    /// Replace the agent token and/or the server token, servers first, one at a time. The new values are made on this Mac,
    /// sent on stdin and never printed. Backups made before a server-token rotation need the old token to restore.
    Rotate {
        name: String,
        /// The token agents join with (and every server's copy of it).
        #[arg(long)]
        agent: bool,
        /// The cluster's server token (`k3s token rotate`; not run on real hardware).
        // Not `--server`: the global `--server URL` of `fluxctl` already owns that name and that argument id, and sharing
        // them made clap panic ("Mismatch between definition and access of `server`") on every `token rotate`.
        #[arg(long)]
        server_secret: bool,
    },
}

#[allow(clippy::large_enum_variant)]
#[derive(Subcommand, Debug)]
pub enum AppleCommand {
    /// etcd snapshots (clusters created with --embedded-etcd): save, ls, delete, prune, pull, restore.
    Snapshot {
        #[command(subcommand)]
        command: SnapshotCommand,
    },
    /// Create a single-server cluster in its own VM: pinned SSH host key, checksum-verified k3s, API readiness, kubeconfig.
    /// The cluster is journalled before its VM exists; if a step fails, run the same command again to resume.
    Create {
        name: String,
        #[command(flatten)]
        vm: VmArgs,
        #[command(flatten)]
        binary: BinaryArgs,
        /// Which Kubernetes the guests run: k3s (default) or Zyvor Kubeza (upstream K3s installed by `zkube`; needs
        /// --kubeza-bundle).
        #[arg(long, value_parser = ["k3s", "kubeza"], default_value = "k3s")]
        distro: String,
        #[command(flatten)]
        kubeza: KubezaArgs,
        /// Where this Mac reaches the API (127.0.0.1:PORT). Use a different port per cluster.
        #[arg(long, default_value_t = DEFAULT_API_PORT)]
        api_port: u16,
        /// Use embedded etcd (`--cluster-init`), which allows more servers and etcd snapshots. Default: SQLite.
        #[arg(long)]
        embedded_etcd: bool,
        /// An extra name or address for the API certificate. Repeatable. 127.0.0.1 is always included.
        #[arg(long, value_name = "NAME")]
        tls_san: Vec<String>,
        /// Where to write the kubeconfig (default: ~/.kube/fluxvm-apple-NAME.yaml).
        #[arg(long)]
        kubeconfig: Option<PathBuf>,
        /// Control-plane nodes: 1, or an odd number up to 7. More than one needs --embedded-etcd (implied). Each is its own
        /// VM; the API is reached through a failover forwarder on this Mac. Give --api-port a free range of eight.
        #[arg(long, default_value_t = 1)]
        servers: u8,
        /// The stable registration endpoint of a multi-server cluster: `proxy` (default; a forwarder on this Mac over every
        /// server's pinned ssh tunnel) or `kube-vip` (also a floating address on the private network; needs --vip).
        #[arg(long, value_parser = ["proxy", "kube-vip"])]
        endpoint: Option<String>,
        /// The kube-vip address on the private network (10.89.x.y); added to the API certificate.
        #[arg(long, value_name = "ADDR")]
        vip: Option<String>,
        /// Flags every server must share, recorded in the journal and put in every server's unit.
        #[arg(long, value_name = "CIDR[,CIDR]")]
        cluster_cidr: Option<String>,
        #[arg(long, value_name = "CIDR[,CIDR]")]
        service_cidr: Option<String>,
        #[arg(long, value_name = "IP")]
        cluster_dns: Option<String>,
        #[arg(long, value_name = "NAME")]
        cluster_domain: Option<String>,
        /// A bundled component to disable besides Traefik: coredns, servicelb, local-storage, metrics-server. Repeatable.
        #[arg(long, value_name = "NAME")]
        disable: Vec<String>,
        #[arg(long)]
        secrets_encryption: bool,
        /// Registries, embedded registry, CIS hardening, add-on profile and Cilium (see docs/apple-k3s-platform.md).
        #[command(flatten)]
        platform: PlatformArgs,
        /// Install the Envoy gateway so apps can be reached by name (a clearer way to say `--addons envoy-gateway`). Without
        /// --gateway, --no-gateway or --addons, a terminal is asked; a script gets no gateway.
        #[arg(long, conflicts_with = "no_gateway")]
        gateway: bool,
        /// Do not install the Envoy gateway and do not ask. Add it later with `fluxctl kube cluster platform envoy-gateway NAME`.
        #[arg(long)]
        no_gateway: bool,
    },
    /// Add a node, in a VM of its own on the cluster's private network. The token is read on the server and goes to the
    /// new node on stdin; it is never printed or put in an argument.
    /// With `--url` and `--token-file` the node joins a cluster that runs on another Mac.
    Join {
        /// The cluster (with --url: the local name under which the node is recorded).
        cluster: String,
        #[command(flatten)]
        vm: VmArgs,
        #[command(flatten)]
        binary: BinaryArgs,
        #[command(flatten)]
        kubeza: KubezaArgs,
        /// Node name (default: CLUSTER-a1, CLUSTER-a2, …).
        #[arg(long)]
        node: Option<String>,
        #[arg(long, value_parser = ["agent", "server"], default_value = "agent")]
        role: String,
        /// https://HOST[:PORT] of a server on another Mac. Needs --token-file.
        #[arg(long, requires = "token_file")]
        url: Option<String>,
        /// A file (mode 600) holding the cluster token, for --url.
        #[arg(long, requires = "url")]
        token_file: Option<PathBuf>,
        /// Keep a node that failed to join instead of deleting it again.
        #[arg(long)]
        keep_failed: bool,
    },
    /// Write the kubeconfig, pointed at 127.0.0.1 (the tunnel), mode 600.
    Kubeconfig {
        name: String,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// The SSH tunnel that publishes the API on 127.0.0.1 (host key pinned, loopback only).
    Tunnel {
        name: String,
        /// Close the tunnel.
        #[arg(long, conflicts_with = "status")]
        stop: bool,
        /// Only say whether it is up.
        #[arg(long)]
        status: bool,
        /// Run in the foreground until stopped (what the LaunchAgent runs); with several servers this is the failover forwarder.
        #[arg(long, conflicts_with_all = ["stop", "status"])]
        foreground: bool,
        /// Install a LaunchAgent that keeps the tunnel up: started at login, restarted whenever it exits.
        #[arg(long, conflicts_with_all = ["stop", "status", "foreground", "remove_agent"])]
        install_agent: bool,
        /// Remove that LaunchAgent.
        #[arg(long, conflicts_with_all = ["stop", "status", "foreground"])]
        remove_agent: bool,
        /// Say whether that LaunchAgent is installed and loaded.
        #[arg(long, conflicts_with_all = ["stop", "status", "foreground", "install_agent", "remove_agent"])]
        agent_status: bool,
    },
    /// Publish services of the first server on this Mac's 127.0.0.1, in the foreground until Ctrl-C: `HOST[:GUEST]`, default
    /// `8080:80`, which is the Gateway API controller of a Kubeza cluster (HTTPRoute hostnames then work with
    /// `curl -H 'Host: ...' http://127.0.0.1:8080/`). Anything open on the node works: a NodePort, a hostPort.
    Publish {
        name: String,
        /// `HOST[:GUEST]`, repeatable.
        #[arg(value_name = "HOST[:GUEST]")]
        ports: Vec<String>,
    },
    /// Take a node out of the cluster properly: cordon, drain, stop k3s, delete the node object (k3s then removes an etcd
    /// member), delete the VM and drop it from the journal. Refuses to break etcd quorum or to remove the only server.
    Remove {
        name: String,
        node: String,
        /// The node is dead: skip the steps that need it and tolerate their failure.
        #[arg(long)]
        force: bool,
        /// Do not drain (pods are not moved first).
        #[arg(long)]
        no_drain: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Replace the agent and/or server token.
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
    /// Checks for a long-lived cluster, each with its fix: servers and etcd quorum, the servers' shared flags, the endpoint
    /// and tunnel LaunchAgent, snapshot schedule and age, token age. Exits non-zero when something fails.
    Doctor {
        name: String,
        /// JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Also audit each server against the CIS profile of `create --harden cis` (read-only).
        #[arg(long)]
        cis: bool,
    },
    /// Write a new journal for a cluster whose journal was lost, from the VMs' ownership labels and the guests. Without
    /// `--accept-host-keys` it only says what it would recover. The SSH host keys pinned at creation cannot be recovered:
    /// this pins whatever each guest presents now. See the docs for the full list of what is lost.
    Rebuild {
        name: String,
        /// Pin the host key each guest presents now (trust on first use) and write the journal.
        #[arg(long)]
        accept_host_keys: bool,
        #[arg(long, default_value_t = DEFAULT_API_PORT)]
        api_port: u16,
        #[command(flatten)]
        vm: VmArgs,
    },
    /// Registries, hardening, GitOps, MetalLB, cert-manager, metrics-server and network policies for an existing cluster.
    Platform {
        #[command(subcommand)]
        command: PlatformCommand,
    },
    /// Every VM, ssh, the k3s service, node readiness and version skew, as JSON. Exits non-zero when unhealthy.
    Status { name: String },
    /// The clusters this Mac knows.
    List,
    /// Stop k3s and the VMs (agents first). Data is kept.
    Stop { name: String },
    /// Start the VMs (server first) and wait until every node is Ready again.
    Start {
        name: String,
        /// Also open the API tunnel.
        #[arg(long)]
        tunnel: bool,
    },
    /// Check that data survives a stop and start.
    Persist {
        #[command(subcommand)]
        command: PersistCommand,
    },
    /// Replace the k3s binary node by node, servers first, with a datastore backup first and a rollback of a node that
    /// does not come back Ready.
    Upgrade {
        name: String,
        #[command(flatten)]
        binary: BinaryArgs,
        /// Upgrade through the system-upgrade-controller, following a k3s release channel (stable, latest, testing, v1.31).
        /// Instead of --binary; see docs/apple-k3s-platform.md.
        #[arg(long, value_name = "CHANNEL", conflicts_with_all = ["binary", "sha256", "sha256_file", "preinstalled"])]
        channel: Option<String>,
        #[arg(long)]
        allow_downgrade: bool,
        /// Skip the automatic backup.
        #[arg(long)]
        no_backup: bool,
        /// Drain each agent before restarting it.
        #[arg(long)]
        drain: bool,
    },
    /// Save the datastore (and the token it needs) as a private file with a `.sha256` next to it. SQLite is stopped for the
    /// copy (seconds); embedded etcd uses a snapshot and keeps running. The file contains the cluster token.
    Backup {
        name: String,
        /// Default: ~/.fluxvm/apple-k3s/backups/NAME/NAME-<time>.tar.gz. Never overwritten.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Replace the datastore from a backup. The checksum is verified before anything is stopped.
    Restore {
        name: String,
        file: PathBuf,
        /// Expected SHA-256 (default: the .sha256 file next to the backup).
        #[arg(long)]
        sha256: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Repair the journal from the VMs' ownership labels after a crash: adopt guests created but not recorded, restore
    /// lost labels, report orphans and guests that belong to someone else (which are never touched).
    Recover {
        name: String,
        /// Also adopt a VM with the expected name and no labels (the crash came before they were written).
        #[arg(long)]
        adopt_unlabelled: bool,
        /// Delete VMs that carry this cluster's labels but are not in the journal.
        #[arg(long)]
        delete_orphans: bool,
    },
    /// Delete the agents, the server, the journal and the kubeconfig.
    Delete {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// The k3s service log of a node.
    Logs {
        name: String,
        #[arg(long)]
        node: Option<String>,
        #[arg(long, default_value_t = 100)]
        lines: u32,
    },
}

fn json<T: serde::Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Turns the binary flags into an install method. `default` is what no flag means: an error for the first server (it must
/// say where k3s comes from), a copy of the server's verified binary for a node that joins.
pub fn resolve_install(b: &BinaryArgs, default: Option<Install>) -> Result<Install> {
    if b.preinstalled {
        return Ok(Install::Preinstalled);
    }
    match &b.binary {
        Some(path) => {
            let entry = path
                .file_name()
                .and_then(|f| f.to_str())
                .unwrap_or(crate::vm_net::Backend::host().k3s_binary());
            let Some(sha) = expected_sha(b.sha256.as_deref(), b.sha256_file.as_deref(), entry)?
            else {
                bail!("--binary requires its published --sha256 (or --sha256-file)");
            };
            let data = read_verified(path, &sha)?;
            Ok(Install::Binary { data, sha256: sha })
        }
        None => {
            if b.sha256.is_some() || b.sha256_file.is_some() {
                bail!("--sha256 needs --binary");
            }
            default.ok_or_else(|| {
                anyhow::anyhow!(
                    "say where k3s comes from: --binary FILE with --sha256, or --preinstalled"
                )
            })
        }
    }
}

/// `kube apple` is the old name of `kube cluster`; say so on stderr, except for the long-running forwarder (its own
/// output goes to a log). Machine output on stdout is never touched.
pub fn deprecation_note(args: &[String]) {
    if wants_deprecation_note(args) {
        eprintln!(
            "note: `fluxctl kube apple` is now `fluxctl kube cluster` (the same command on a Mac and on Linux); the old name still works."
        );
    }
}

fn wants_deprecation_note(args: &[String]) -> bool {
    let typed = |w: &str| args.iter().any(|a| a == w);
    typed("apple") && !typed("cluster") && !typed("--foreground")
}

/// `kube cluster create`: build the request from the flags and run the lifecycle. Shared with `fluxctl up`, which
/// parses these same flags for its default cluster, so there is one create path.
pub(crate) async fn create_value<H: host::Host>(
    h: &H,
    store: &Store,
    command: AppleCommand,
) -> Result<serde_json::Value> {
    let AppleCommand::Create {
        name,
        vm,
        binary,
        distro,
        kubeza,
        api_port,
        embedded_etcd,
        tls_san,
        kubeconfig,
        servers,
        endpoint,
        vip,
        cluster_cidr,
        service_cidr,
        cluster_dns,
        cluster_domain,
        mut disable,
        secrets_encryption,
        mut platform,
        gateway,
        no_gateway,
    } = command
    else {
        unreachable!("create_value is only called with a Create command")
    };
    let kubeza_install = kubeza.install(h.backend().guest_arch())?;
    let is_kubeza = distro == "kubeza";
    let install = match (is_kubeza, kubeza_install) {
        (true, Some(i)) => i,
        (true, None) => {
            bail!("--distro kubeza needs --kubeza-bundle DIR (an unpacked Kubeza release bundle)")
        }
        (false, Some(_)) => bail!("--kubeza-bundle needs --distro kubeza"),
        (false, None) => resolve_install(&binary, None)?,
    };
    if is_kubeza {
        // Kubeza brings its own gateway (Setura), and its settings live in files FluxVM's platform steps do not write.
        let flags = cluster_cidr.is_some()
            || service_cidr.is_some()
            || cluster_dns.is_some()
            || cluster_domain.is_some()
            || !disable.is_empty()
            || secrets_encryption;
        if flags || gateway || !platform.is_empty() || endpoint.as_deref() == Some("kube-vip") {
            bail!(
                "--distro kubeza does not take --cluster-cidr, --service-cidr, --cluster-dns, --cluster-domain, --disable, --secrets-encryption (always on), --gateway, --endpoint kube-vip or the platform flags yet"
            );
        }
    }
    let no_gateway = no_gateway || is_kubeza;
    // The gateway choice is made before any VM exists, so a contradiction costs nothing.
    let choice = gateway_choice::decide(
        platform.addons.as_deref(),
        gateway,
        no_gateway,
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
    )?;
    let (addons, gateway_installed) =
        gateway_choice::resolve(platform.addons.take(), choice, || {
            gateway_choice::ask(&mut std::io::stdin().lock(), &mut std::io::stderr())
        })?;
    platform.addons = addons;
    // Platform flags are checked (and the registries file read) before any VM exists.
    let platform_plan = if platform.is_empty() {
        None
    } else {
        Some(platform_cmd::plan_from_args(&platform)?)
    };
    for d in platform_plan.iter().flat_map(|p| p.disable.iter()) {
        if !disable.contains(d) {
            disable.push(d.clone());
        }
    }
    let req = lifecycle::CreateReq {
        name,
        params: vm.params(),
        api_port,
        // More than one server only works with embedded etcd, so asking for several implies it.
        datastore: if embedded_etcd || servers > 1 {
            Datastore::Etcd
        } else {
            Datastore::Sqlite
        },
        tls_sans: tls_san,
        install,
        kubeconfig,
        user: h.user(),
        servers,
        endpoint: endpoint.as_deref().map(|e| {
            if e == "kube-vip" {
                EndpointKind::KubeVip
            } else {
                EndpointKind::Proxy
            }
        }),
        vip,
        flags: SharedFlags {
            cluster_cidr,
            service_cidr,
            cluster_dns,
            cluster_domain,
            disable,
            secrets_encryption,
        },
    };
    let report = lifecycle::create(h, store, &req).await?;
    // A new cluster backs itself up every day (see `fluxctl kube backup schedule`).
    crate::kube_backups::enable_default(store, &req.name);
    let note = if is_kubeza {
        "gateway: Kubeza installs its own (Setura, Gateway API); its image is pulled by the cluster"
            .to_owned()
    } else {
        gateway_choice::choice_note(choice, gateway_installed).replace("NAME", &req.name)
    };
    let Some(plan) = platform_plan else {
        // Nothing was asked for, but the choice is still recorded so the report says why there is no gateway.
        let mut v = serde_json::to_value(&report)?;
        v["platform"] = serde_json::json!({ "choices": [note] });
        return Ok(v);
    };
    let mut v = serde_json::to_value(&report)?;
    let mut applied =
        serde_json::to_value(platform_cmd::after_create(h, store, &req.name, &plan).await?)?;
    applied["choices"] = serde_json::json!([note]);
    v["platform"] = applied;
    Ok(v)
}

/// The global flags that say where a cluster's VMs are, as the environment variables that mean the same.
static VM_SOURCE: OnceLock<Vec<(&'static str, OsString)>> = OnceLock::new();

pub fn vm_source_env(
    config: Option<&Path>,
    state_dir: Option<&Path>,
    server: Option<&str>,
    token: Option<&str>,
    context: Option<&str>,
) -> Vec<(&'static str, OsString)> {
    [
        ("FLUXVM_CONFIG", config.map(OsString::from)),
        ("FLUXVM_STATE_DIR", state_dir.map(OsString::from)),
        ("FLUXVM_URL", server.map(OsString::from)),
        ("FLUXVM_TOKEN", token.map(OsString::from)),
        ("FLUXCTL_CONTEXT", context.map(OsString::from)),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((name, value?)))
    .collect()
}

pub fn set_vm_source(env: Vec<(&'static str, OsString)>) {
    let _ = VM_SOURCE.set(env);
}

/// For the forwarder, which is a new process (and, through [`crate::agent_env`], for LaunchAgents): without these it looks for the servers in the default state directory.
pub(crate) fn vm_source() -> impl Iterator<Item = (&'static str, &'static OsString)> {
    VM_SOURCE.get().into_iter().flatten().map(|(k, v)| (*k, v))
}

pub async fn run<A: VmApi>(api: &A, command: AppleCommand) -> Result<()> {
    if let AppleCommand::Platform { command: c } = &command
        && c.is_offline()
    {
        let AppleCommand::Platform { command: c } = command else {
            unreachable!()
        };
        return platform_cmd::run_offline(c);
    }
    let store = Store::new(default_root()?);
    // The first connection to a guest happens through `RealHost`; reading the key and user fails early and clearly.
    let user = match &command {
        AppleCommand::Create { vm, .. }
        | AppleCommand::Join { vm, .. }
        | AppleCommand::Rebuild { vm, .. } => vm.user.clone(),
        _ => None,
    };
    let h = host::RealHost::new(api, &store, user)?;
    use host::Host;
    if matches!(command, AppleCommand::Create { .. }) {
        return json(&create_value(&h, &store, command).await?);
    }
    match command {
        AppleCommand::Create { .. } => unreachable!("handled above"),
        AppleCommand::Join { cluster, vm, binary, kubeza, node, role, url, token_file, keep_failed } => {
            let external = url.zip(token_file);
            let default = external.is_none().then_some(Install::FromServer);
            let install = match kubeza.install(h.backend().guest_arch())? {
                Some(i) => i,
                None => resolve_install(&binary, default)?,
            };
            let req = lifecycle::JoinReq {
                cluster,
                node,
                role: if role == "server" { Role::Server } else { Role::Agent },
                install,
                external,
                params: vm.params(),
                user: h.user(),
                keep_failed,
            };
            json(&lifecycle::join(&h, &store, &req).await?)
        }
        AppleCommand::Kubeconfig { name, output } => {
            let p = lifecycle::kubeconfig(&h, &store, &name, output.as_deref()).await?;
            println!("{}", p.display());
            Ok(())
        }
        AppleCommand::Tunnel { name, stop, status, foreground, install_agent, remove_agent, agent_status } => {
            let st = store.require(&name)?;
            if foreground {
                return h.serve_tunnel(&st).await;
            }
            if install_agent {
                let plist = h.install_tunnel_agent(&st)?;
                return json(&serde_json::json!({"installed": plist, "note": "started at login and restarted whenever it exits; if the guests were stopped it retries until they are back"}));
            }
            if remove_agent {
                return json(&serde_json::json!({"removed": h.remove_tunnel_agent(&st)?}));
            }
            if agent_status {
                return json(&h.tunnel_agent_status(&st)?);
            }
            if status {
                return json(&serde_json::json!({"up": h.tunnel_up(&st), "port": st.api_port}));
            }
            if stop {
                return json(&serde_json::json!({"stopped": h.stop_tunnel(&st)}));
            }
            let pid = h.start_tunnel(&st).await?;
            json(&serde_json::json!({"pid": pid, "listen": format!("127.0.0.1:{}", st.api_port)}))
        }
        AppleCommand::Publish { name, ports } => {
            let st = store.require(&name)?;
            let specs = if ports.is_empty() { vec!["8080:80".to_owned()] } else { ports };
            let mut pairs = Vec::new();
            for spec in &specs {
                pairs.push(script::parse_publish(spec).map_err(|e| anyhow::anyhow!(e))?);
            }
            for (host, guest) in &pairs {
                eprintln!("publishing 127.0.0.1:{host} -> {name} port {guest} (Ctrl-C to stop)");
            }
            h.serve_publish(&st, &pairs).await
        }
        AppleCommand::Status { name } => {
            let s = lifecycle::status(&h, &store, &name).await?;
            json(&s)?;
            if !s.healthy {
                bail!("{name} is not healthy");
            }
            Ok(())
        }
        AppleCommand::List => json(
            &store
                .list()?
                .iter()
                .map(|s| {
                    serde_json::json!({
                        "name": s.name, "phase": s.phase, "datastore": s.datastore, "api_port": s.api_port,
                        "k3s_version": s.k3s_version,
                        "nodes": s.nodes.iter().map(|n| serde_json::json!({"name": n.name, "role": n.role, "joined": n.joined})).collect::<Vec<_>>(),
                    })
                })
                .collect::<Vec<_>>(),
        ),
        AppleCommand::Stop { name } => json(&lifecycle::stop(&h, &store, &name).await?),
        AppleCommand::Start { name, tunnel } => json(&lifecycle::start(&h, &store, &name, tunnel).await?),
        AppleCommand::Persist { command } => match command {
            PersistCommand::Mark { name } => json(&lifecycle::persist_mark(&h, &store, &name).await?),
            PersistCommand::Verify { name, allow_same_boot } => {
                let r = lifecycle::persist_verify(&h, &store, &name, allow_same_boot).await?;
                json(&r)?;
                if !r.ok {
                    bail!("persistence check failed");
                }
                Ok(())
            }
            PersistCommand::Cycle { name } => {
                let r = lifecycle::persist_cycle(&h, &store, &name).await?;
                json(&r)?;
                if !r.ok {
                    bail!("persistence check failed");
                }
                Ok(())
            }
        },
        AppleCommand::Upgrade { name, channel: Some(channel), allow_downgrade, no_backup, drain, .. } => {
            platform_cmd::upgrade_channel(&h, &store, &name, channel, allow_downgrade, no_backup, drain).await
        }
        AppleCommand::Upgrade { name, binary, allow_downgrade, no_backup, drain, channel: None } => {
            let Install::Binary { data, sha256 } = resolve_install(&binary, None)? else {
                bail!("upgrade needs --binary with its checksum");
            };
            let req = lifecycle::UpgradeReq { binary: data, sha256, allow_downgrade, backup: !no_backup, drain };
            json(&lifecycle::upgrade(&h, &store, &name, &req).await?)
        }
        AppleCommand::Snapshot { command } => match command {
            SnapshotCommand::Save { name, label } => {
                println!("{}", lifecycle::snapshot_save(&h, &store, &name, label.as_deref()).await?);
                Ok(())
            }
            SnapshotCommand::Ls { name } => {
                println!("{}", lifecycle::snapshot_ls(&h, &store, &name).await?);
                Ok(())
            }
            SnapshotCommand::Delete { name, snapshot } => {
                lifecycle::snapshot_delete(&h, &store, &name, &snapshot).await
            }
            SnapshotCommand::Prune { name, prefix, retention } => {
                println!("{}", lifecycle::snapshot_prune(&h, &store, &name, &prefix, retention).await?);
                Ok(())
            }
            SnapshotCommand::Pull { name, snapshot, output } => {
                json(&lifecycle::snapshot_pull(&h, &store, &name, &snapshot, output).await?)
            }
            SnapshotCommand::Restore { name, snapshot, yes, rejoin_servers: true, from_node } => {
                platform_cmd::restore_rejoin(&h, &store, &name, snapshot, from_node, yes).await
            }
            SnapshotCommand::Restore { name, snapshot, yes, .. } => {
                lifecycle::snapshot_restore(&h, &store, &name, &snapshot, yes).await
            }
            SnapshotCommand::Schedule {
                name, cron, retention, compress, s3_endpoint, s3_bucket, s3_region, s3_folder, s3_credentials_file, reset, show,
            } => {
                let action = if reset {
                    ops::ScheduleAction::Reset
                } else if show {
                    ops::ScheduleAction::Show
                } else {
                    let s3 = s3_endpoint.zip(s3_bucket).map(|(endpoint, bucket)| S3Target {
                        endpoint,
                        bucket,
                        region: s3_region,
                        folder: s3_folder,
                    });
                    // Credentials are read here, from a private file or the environment, and only when there is a target.
                    let secret = match &s3 {
                        Some(_) => Some(S3Secret::load(s3_credentials_file.as_deref(), &|k| std::env::var(k).ok())?),
                        None => None,
                    };
                    ops::ScheduleAction::Set(Box::new(SnapshotPolicy { cron, retention, compress, s3 }), secret)
                };
                json(&ops::snapshot_schedule(&h, &store, &name, action).await?)
            }
        },
        AppleCommand::Remove { name, node, force, no_drain, yes } => {
            json(&ops::remove_node(&h, &store, &name, &ops::RemoveReq { node, force, yes, no_drain }).await?)
        }
        AppleCommand::Token { command: TokenCommand::Rotate { name, agent, server_secret } } => {
            json(&ops::token_rotate(&h, &store, &name, &ops::RotateReq { agent, server: server_secret }).await?)
        }
        AppleCommand::Platform { command } => platform_cmd::run(&h, &store, command).await,
        AppleCommand::Doctor { name, json: as_json, cis } => {
            let mut r = doctor::doctor(&h, &store, &name).await?;
            if cis {
                let st = store.require(&name)?;
                r.findings.extend(platform_cmd::cis_findings(&platform::HostRemote { h: &h, st: &st }, &name).await);
                r.ok = r.findings.iter().all(|f| f.level != doctor::Level::Fail);
            }
            if as_json {
                json(&r)?;
            } else {
                print!("{}", doctor::render(&r));
            }
            if !r.ok {
                bail!("{name}: doctor found problems that fail the cluster");
            }
            Ok(())
        }
        AppleCommand::Rebuild { name, accept_host_keys, api_port, vm } => {
            let req = ops::RebuildReq { user: h.user(), api_port, params: vm.params(), accept_host_keys };
            json(&ops::rebuild(&h, &store, &name, &req).await?)
        }
        AppleCommand::Backup { name, output } => json(&lifecycle::backup(&h, &store, &name, output).await?),
        AppleCommand::Restore { name, file, sha256, yes } => {
            json(&lifecycle::restore(&h, &store, &name, &file, sha256.as_deref(), yes).await?)
        }
        AppleCommand::Recover { name, adopt_unlabelled, delete_orphans } => json(
            &lifecycle::recover(&h, &store, &name, &lifecycle::RecoverOpts { adopt_unlabelled, delete_orphans }).await?,
        ),
        AppleCommand::Delete { name, yes } => {
            let r = lifecycle::delete(&h, &store, &name, yes).await?;
            json(&r)?;
            if !r.failed.is_empty() {
                bail!("some nodes could not be deleted; run the command again to retry them");
            }
            Ok(())
        }
        AppleCommand::Logs { name, node, lines } => {
            println!("{}", lifecycle::logs(&h, &store, &name, node.as_deref(), lines).await?);
            Ok(())
        }
    }
}
