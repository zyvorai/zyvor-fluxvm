// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use clap::{ColorChoice, CommandFactory, FromArgMatches, Parser, Subcommand};
use fluxvm_api as api;
#[cfg(unix)]
use fluxvm_api::docker_engine;
use fluxvm_core::{
    config::Config,
    model::{
        BackendKind, ClaimOverrides, DirectMode, DirectSpec, MigrationMode,
        MigrationReceiverRequest, MigrationStartRequest, ResourcePatch,
    },
};
use fluxvm_guest_protocol::AgentResponse;
use fluxvm_image::{self as image, BuildImageRequest};
use fluxvm_scheduler::{SandboxCreateRequest, VmManager};
use std::ffi::OsString;
use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

mod agent_env;
mod agent_session;
mod agents_cmd;
mod alerts_cmd;
mod audit_cmd;
mod backup_verify_cmd;
mod cli_errors;
mod cloud;
mod cloud_doctor;
mod cluster;
mod cluster_cmd;
mod cluster_pair;
mod cluster_remote;
mod cluster_report;
mod completion_cmd;
mod compose;
mod config_check;
mod contexts;
mod create;
mod daemon_service;
mod default_config;
mod df_cmd;
mod docker_builds_cmd;
mod docker_context_cmd;
mod docker_host;
mod doctor;
mod events_cmd;
mod exec_policy_check;
mod explain;
mod find_cmd;
mod fleet_cli;
mod fleet_client;
mod gateway;
mod guard_cmd;
mod guest_cmd;
mod guest_exit;
mod helper_agent;
mod host_plan;
mod image_mgmt;
mod image_supply;
mod infer;
mod instancetype_cmd;
mod kube_addons;
mod kube_app_cmd;
mod kube_apple;
mod kube_apps;
mod kube_backup;
mod kube_backups;
mod kube_certs;
mod kube_chaos;
mod kube_checkpoint;
mod kube_cis;
mod kube_connect;
mod kube_cp;
mod kube_dev;
mod kube_diff;
mod kube_doctor;
mod kube_drain;
mod kube_explain;
mod kube_forward;
mod kube_git;
mod kube_harden;
mod kube_host;
mod kube_hostsvc;
mod kube_ingress;
mod kube_kairon;
mod kube_kubeconfig;
mod kube_lan;
mod kube_logs;
mod kube_mcp;
mod kube_menubar;
mod kube_names;
mod kube_node_agent;
mod kube_notify;
mod kube_ops;
mod kube_pin;
mod kube_policy;
mod kube_preflight;
mod kube_project;
mod kube_prompt;
mod start_cmd;
// Not wired to a command yet; only its tests use it.
mod expose;
mod kernel_cmd;
#[allow(dead_code)]
mod kube_provision;
mod kube_ps;
mod kube_recipes;
mod kube_registry;
mod kube_resolver;
mod kube_route;
mod kube_secrets;
mod kube_share;
mod kube_sync;
mod kube_tls;
mod kube_trim;
mod kube_upgrade;
mod label_filter;
mod launch_agent;
mod mac_backup;
mod mac_build;
mod mac_build_exec;
mod mac_cache;
mod mac_checkpoint;
mod mac_cmd;
mod mac_compose;
mod mac_compose_cfg;
mod mac_compose_ext;
mod mac_compose_fleet;
mod mac_compose_watch;
mod mac_config;
mod mac_cp;
mod mac_doctor;
mod mac_dp;
mod mac_errors;
mod mac_events;
mod mac_exec;
mod mac_fleet;
mod mac_fleet_agg;
mod mac_fleet_boot;
mod mac_fleet_import;
mod mac_fleet_inv;
mod mac_fleet_label;
mod mac_fleet_lease;
mod mac_fleet_login;
mod mac_fleet_ops;
mod mac_fleet_remote;
mod mac_fleet_roll;
mod mac_fleet_run;
mod mac_fleet_sched;
mod mac_fleet_ssh;
mod mac_fleet_status;
mod mac_fleet_timed;
mod mac_fleet_view;
mod mac_fork;
mod mac_health;
mod mac_host;
mod mac_ignore;
mod mac_image_ops;
mod mac_imgstat;
mod mac_imgx;
mod mac_inspect;
mod mac_instance;
mod mac_ipsw;
mod mac_json;
mod mac_lifecycle;
mod mac_local;
mod mac_login;
mod mac_mcp;
mod mac_metrics;
mod mac_more;
mod mac_net;
mod mac_notify;
mod mac_ops;
mod mac_plus;
mod mac_ports;
mod mac_queue;
mod mac_ready;
mod mac_reap;
mod mac_res;
mod mac_rm;
mod mac_runner;
mod mac_runner_life;
mod mac_runner_pool;
mod mac_sched;
mod mac_secrets;
mod mac_since;
mod mac_store;
mod mac_supervise;
mod mac_sysdisk;
mod mac_sysinfo;
mod mac_tmpl;
mod mac_trust;
mod mac_ux;
mod mac_ux_base;
mod mac_ux_init;
mod mac_ux_status;
mod mac_volume;
mod mcp;
mod mcp_install;
mod named_ref;
mod netobs;
mod node_agent;
mod output;
mod port_forward;
mod protect_cmd;
mod prune_cmd;
mod recipes;
mod remote;
mod run;
mod sandbox_run;
mod scan_cmd;
mod self_test_cmd;
mod setup_doctor_cmd;
mod share_cmd;
mod ssh_cwd;
mod stable_exe;
mod stack;
mod stack_fleet;
mod status;
mod studio_publish;
mod styles;
mod supply_errors;
mod support_cmd;
mod templates_cmd;
#[cfg(test)]
mod testkit;
mod token_cmd;
mod top_cmd;
mod up;
mod upgrade_cmd;
mod usage_cmd;
mod user_cmd;
mod user_config;
mod vm_env;
mod vm_env_plan;
mod vm_env_up;
mod vm_net;
mod vm_spec;
mod vz_doctor;
mod whatif;

#[derive(Parser)]
#[command(
    name = "fluxctl",
    version,
    about = "CLI to install, manage, and troubleshoot FluxVM hosts",
    long_about = styles::LONG_ABOUT,
    help_template = styles::HELP_TEMPLATE,
    styles = styles::STYLES,
    arg_required_else_help = true,
    propagate_version = true,
)]
struct Cli {
    #[arg(long, env = "FLUXVM_CONFIG", help_heading = "Global Flags")]
    config: Option<PathBuf>,
    /// Address `fluxctl serve` listens on (`host:port`), overriding `listen` in the config. With `service install`
    /// it is written into the LaunchAgent, so a second daemon is one command.
    #[arg(
        long,
        env = "FLUXVM_LISTEN",
        global = true,
        help_heading = "Global Flags"
    )]
    listen: Option<String>,
    /// State directory, overriding `state_dir` in the config. A second daemon needs its own.
    #[arg(
        long,
        env = "FLUXVM_STATE_DIR",
        global = true,
        help_heading = "Global Flags"
    )]
    state_dir: Option<PathBuf>,
    /// Output format for list-style commands (`list`, `list-images`, `snapshot-list`,
    /// `disk list`, `vm-template list`, `context list`, `events`, `sandbox list`) and for
    /// `doctor`; `fleet` prints tables on a terminal unless this is given. Other commands print JSON.
    #[arg(
        id = "output_format",
        short = 'o',
        long = "output-format",
        global = true,
        value_enum,
        default_value_t = output::OutputFormat::Json,
        env = "FLUXCTL_OUTPUT",
        help_heading = "Global Flags"
    )]
    output: output::OutputFormat,
    /// Drive a remote daemon over REST (e.g. `http://host:7788`) instead of
    /// the local state dir. Covers the core VM verbs.
    #[arg(long, env = "FLUXVM_URL", global = true, help_heading = "Global Flags")]
    server: Option<String>,
    /// Bearer token for `--server`.
    #[arg(
        long = "server-token",
        env = "FLUXVM_TOKEN",
        global = true,
        hide_env_values = true,
        help_heading = "Global Flags"
    )]
    server_token: Option<String>,
    /// Current TOTP code for tokens that need step-up MFA (`[[auth.mfa]]`),
    /// sent as `X-Fluxvm-Totp` with remote requests.
    #[arg(
        long,
        env = "FLUXVM_TOTP",
        global = true,
        hide_env_values = true,
        help_heading = "Global Flags"
    )]
    totp: Option<String>,
    /// Named remote from `fluxctl context add` (`local` forces local mode).
    /// Defaults to the current context, if one is set.
    #[arg(
        long,
        env = "FLUXCTL_CONTEXT",
        global = true,
        help_heading = "Global Flags"
    )]
    context: Option<String>,
    #[command(subcommand)]
    command: Command,
}

/// Run a stack on a node of a `fluxvm-agent central` fleet. The node's own API is then called with `--server-token`.
#[derive(clap::Args, Clone, Default)]
struct StackFleet {
    /// Base URL of the fleet registry, e.g. `http://fleet-registry:7799`.
    #[arg(long)]
    fleet: Option<String>,
    /// Bearer token of the fleet registry.
    #[arg(long, env = "FLUXVM_AGENT_TOKEN", hide_env_values = true)]
    fleet_token: Option<String>,
}

/// Options shared by the `fluxctl docker` commands that create or supervise the engine VM.
#[derive(clap::Args, Clone)]
struct DockerEngineArgs {
    /// Name of the engine VM.
    #[arg(long, default_value = docker_host::DEFAULT_NAME)]
    name: String,
    #[arg(long, default_value_t = 2)]
    cpus: u8,
    #[arg(long, default_value_t = 3072)]
    memory_mib: u64,
    /// Disk size for the VM and everything Docker stores in it.
    #[arg(long, default_value_t = 40)]
    disk_gib: u64,
    /// Image name or path (default on macOS: debian-13).
    #[arg(long)]
    image: Option<String>,
    /// Share a host directory into the VM: HOST or HOST:GUEST[:ro]. The guest path defaults to the host path, so bind
    /// mounts (`-v $PWD/conf:/etc/conf`, Compose `volumes:`) resolve on both sides. Repeatable; only applies when the
    /// VM is created.
    #[arg(long, value_name = "HOST[:GUEST][:ro]")]
    share: Vec<String>,
    /// Where the Mac's Docker CLI connects (default: {run_dir}/docker-engine.sock).
    #[arg(long)]
    socket: Option<std::path::PathBuf>,
    /// Login user in the VM (default: your local user name).
    #[arg(long, short = 'l')]
    user: Option<String>,
    /// Forward 127.0.0.1:HOST on this Mac to the guest's loopback port GUEST (default: the same number), over the engine's SSH
    /// connection. Needed to reach a container published as `-p 127.0.0.1:PORT:…` from the Mac. Repeatable.
    #[arg(long, short = 'p', value_name = "HOST[:GUEST]")]
    publish: Vec<String>,
}

impl DockerEngineArgs {
    fn options(&self) -> docker_host::EngineOptions {
        docker_host::EngineOptions {
            name: self.name.clone(),
            cpus: self.cpus,
            memory_mib: self.memory_mib,
            disk_gib: self.disk_gib,
            image: self.image.clone(),
            shares: self.share.clone(),
            socket: self.socket.clone(),
            user: self.user.clone(),
            publish: self.publish.clone(),
        }
    }
}

#[derive(Subcommand)]
enum DockerCommand {
    /// Invoke the installed Docker CLI, including plugins. Use -- before Docker arguments.
    Cli {
        /// Engine socket from 'fluxctl docker up --socket' (defaults to FluxVM's managed engine).
        #[arg(long)]
        socket: Option<PathBuf>,
        #[arg(last = true, value_name = "DOCKER_ARG")]
        args: Vec<OsString>,
    },
    /// Forward an ordinary Docker command (run, compose, buildx, volume, etc.).
    #[command(external_subcommand)]
    Forward(Vec<OsString>),
    /// Create or start a Docker engine VM and publish its socket on this Mac. Idempotent. Unlike the built-in Docker
    /// subset (`docker_sock`), this runs a real `dockerd`: `docker build`, Compose, bind mounts and networks all work.
    Up(DockerEngineArgs),
    /// The VM, its address and whether the socket answers, as JSON.
    Status(DockerEngineArgs),
    /// Print `export DOCKER_HOST=unix://…` for this engine (`eval "$(fluxctl docker env)"`).
    Env(DockerEngineArgs),
    /// Stop the forward and the VM. `--purge` also deletes the VM and everything Docker stored in it.
    Down {
        #[command(flatten)]
        engine: DockerEngineArgs,
        #[arg(long)]
        purge: bool,
    },
    /// Keep the VM running and the socket answering until stopped (what the LaunchAgent runs).
    Supervise {
        #[command(flatten)]
        engine: DockerEngineArgs,
        /// Seconds between health checks.
        #[arg(long, default_value_t = 30)]
        every: u64,
    },
    /// The `docker build` history of the daemon's built-in Docker socket (what Studio shows under Images, Builds).
    Builds(docker_builds_cmd::BuildsArgs),
    /// The `fluxvm` docker CLI context (`docker --context fluxvm ps`): install, uninstall, repair, status. `up` makes it for you.
    Context {
        #[command(subcommand)]
        command: docker_context_cmd::ContextCommand,
    },
    /// Run `supervise` as a LaunchAgent of the logged-in user: starts at login, restarts if it exits.
    Agent {
        #[command(subcommand)]
        command: DockerAgentCommand,
    },
}

#[derive(Subcommand)]
enum DockerAgentCommand {
    /// Write ~/Library/LaunchAgents/dev.zyvor.fluxvm.docker-engine.plist with these options and load it.
    Install(DockerEngineArgs),
    /// Unload and delete it.
    Uninstall,
    /// Whether it is installed and loaded, its pid and last exit code, as JSON.
    Status,
}

/// Options shared by the `fluxctl kube` commands that create or supervise the cluster VM.
#[derive(clap::Args, Clone)]
struct KubeArgs {
    /// Name of the VM, the node and the kubeconfig context (lowercase letters, digits, dashes). `--cluster` is the same flag:
    /// `kube run` and the other app commands say `--cluster`, and the hints they print name the commands below with it.
    #[arg(long, visible_alias = "cluster", default_value = kube_host::DEFAULT_NAME)]
    name: String,
    #[arg(long, default_value_t = 2)]
    cpus: u8,
    #[arg(long, default_value_t = 4096)]
    memory_mib: u64,
    /// Disk size for the VM, the images and everything the cluster stores.
    #[arg(long, default_value_t = 30)]
    disk_gib: u64,
    /// Image name or path (default on macOS: debian-13).
    #[arg(long)]
    image: Option<String>,
    /// Share a host directory into the VM: HOST or HOST:GUEST[:ro]. The guest path defaults to the host path, so
    /// `hostPath` volumes resolve on both sides. Repeatable; only applies when the VM is created.
    #[arg(long, value_name = "HOST[:GUEST][:ro]")]
    share: Vec<String>,
    /// Login user in the VM (default: your local user name).
    #[arg(long, short = 'l')]
    user: Option<String>,
    /// Forward 127.0.0.1:HOST on this Mac to the guest's loopback port GUEST (default: the same number), for NodePort
    /// services and the like. Repeatable.
    #[arg(long, short = 'p', value_name = "HOST[:GUEST]")]
    publish: Vec<String>,
    /// Where this Mac reaches the Kubernetes API server (127.0.0.1:PORT).
    ///
    /// Default: the port the cluster already has in its kubeconfig, else 6443.
    #[arg(long)]
    api_port: Option<u16>,
    /// A k3s release such as v1.31.4+k3s1 (default: the installer's stable channel). Only applies when the VM is created.
    #[arg(long)]
    k3s_version: Option<String>,
    /// An extra `k3s server` argument, for example `--k3s-arg=--disable=metrics-server`. Repeatable; only applies when
    /// the VM is created.
    #[arg(long, value_name = "ARG")]
    k3s_arg: Vec<String>,
    /// Keep k3s's bundled Traefik ingress controller (off by default).
    #[arg(long)]
    traefik: bool,
    /// Where to write the kubeconfig (default: ~/.kube/fluxvm-NAME.yaml).
    #[arg(long)]
    kubeconfig: Option<std::path::PathBuf>,
    /// Extra agent nodes, each its own VM (NAME-w1, NAME-w2, …) joined to the server. 0 to 8. Running `up` again with a
    /// larger number adds nodes; `down` stops them all.
    #[arg(long, default_value_t = 0)]
    workers: u8,
    /// Install k3s from a folder made by `fluxctl kube fetch` instead of the internet (an absolute path of letters,
    /// digits and - _ . / only). Only applies when a VM is created.
    #[arg(long, value_name = "DIR")]
    offline: Option<std::path::PathBuf>,
    /// The pod network: `flannel`, k3s's bundled one (the default on macOS and with `--offline`), or `cilium`, installed
    /// from helm.cilium.io on first boot (the default elsewhere; not with `--offline`). On a Mac Cilium did not come up on
    /// the test machine, so it is opt-in there. Only applies when a VM is created.
    #[arg(long, value_name = "cilium|flannel")]
    cni: Option<String>,
    /// The Cilium chart version to install.
    #[arg(long, default_value = kube_host::CILIUM_VERSION)]
    cilium_version: String,
    /// Do not add the cluster to ~/.kube/config. By default `up` adds a context named after the cluster (and makes it
    /// current only if you have none), so plain `kubectl` works; `down --purge` takes it out again.
    #[arg(long)]
    no_merge_kubeconfig: bool,
    /// Run `linux/amd64` images through the Mac's Rosetta, so an image published only for Intel starts instead of failing
    /// with `exec format error`. Needs Rosetta installed on this Mac. Only applies when a VM is created.
    #[arg(long)]
    rosetta: bool,
}

impl KubeArgs {
    fn options(&self) -> Result<kube_host::KubeOptions> {
        let cni = match &self.cni {
            Some(c) => kube_host::Cni::parse(c)?,
            None => kube_host::Cni::default_for(self.offline.is_some()),
        };
        Ok(kube_host::KubeOptions {
            name: self.name.clone(),
            cpus: self.cpus,
            memory_mib: self.memory_mib,
            disk_gib: self.disk_gib,
            image: self.image.clone(),
            shares: self.share.clone(),
            user: self.user.clone(),
            publish: self.publish.clone(),
            api_port: self.api_port.unwrap_or_else(|| {
                kube_host::recorded_api_port(&self.name, self.kubeconfig.as_deref())
                    .unwrap_or(kube_host::DEFAULT_API_PORT)
            }),
            k3s_version: self.k3s_version.clone(),
            k3s_args: self.k3s_arg.clone(),
            traefik: self.traefik,
            kubeconfig: self.kubeconfig.clone(),
            workers: self.workers,
            offline: self.offline.clone(),
            cni,
            cilium_version: self.cilium_version.clone(),
            no_merge: self.no_merge_kubeconfig,
            rosetta: self.rosetta,
        })
    }
}

#[derive(Subcommand)]
enum KubeGitCommand {
    /// Install the hook in the current repository (`.git/hooks/post-checkout`).
    Install {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Replace a post-checkout hook that fluxctl did not write.
        #[arg(long)]
        force: bool,
    },
    /// Remove the hook this command installed.
    Uninstall,
    /// What the hook does for this repository: whether it is installed, whose state the cluster holds, which branches are saved.
    Status {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// What the hook runs after a branch checkout. Not meant to be run by hand.
    #[command(hide = true)]
    Hook {
        #[command(flatten)]
        cluster: KubeArgs,
    },
}

#[derive(Subcommand)]
enum KubeLanCommand {
    /// Relay the API from one private address of one interface to this Mac's 127.0.0.1, in the foreground, until Ctrl-C
    /// or `--minutes`. TLS passes through, so clients still need the cluster's kubeconfig. Prints the plan; `--yes` opens
    /// it. `fluxctl kube lan forward --interface en0`, then add `--yes`.
    Forward {
        #[command(flatten)]
        cluster: KubeArgs,
        #[command(flatten)]
        args: kube_lan::ForwardArgs,
    },
}

#[derive(Subcommand)]
enum KubeResolverCommand {
    /// Write /etc/resolver/cluster.local (and svc.cluster.local) pointing at the cluster's DNS. Needs `fluxctl kube route
    /// --install` first. Prints the plan; `--yes` runs the sudo commands.
    /// `fluxctl kube resolver install`, then add `--yes`.
    Install {
        #[command(flatten)]
        cluster: KubeArgs,
        #[command(flatten)]
        confirm: kube_resolver::Confirm,
    },
    /// Remove the resolver files fluxctl wrote (never others). Prints the plan; `--yes` runs it.
    Remove {
        #[command(flatten)]
        confirm: kube_resolver::Confirm,
    },
    /// Whether the resolver files are there and still point at the cluster's DNS. Changes nothing.
    Status {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum KubeCommand {
    /// Generated k3s configuration: add-on toggles, Cilium, registries and airgap, hardening, etcd HA and snapshots,
    /// node flags, kubeconfig merge, preflight checks, virtiofs volume and Rosetta recipes. Nothing here creates a cluster.
    Addons {
        #[command(subcommand)]
        command: kube_addons::AddonsCommand,
    },
    /// Create or start a k3s cluster in a VM (a server, plus workers with --workers), publish its API server on this Mac and write a
    /// kubeconfig.
    /// Idempotent. The first run downloads k3s and takes a few minutes.
    Up(KubeArgs),
    /// The VM, its address, whether the API answers and where the kubeconfig is, as JSON.
    Status(KubeArgs),
    /// Why the cluster is unhealthy and the exact command to run: the VM, the API, sleep, the supervisor agent, the Mac's
    /// login session and `kube doctor`'s findings in one list, worst first. Exits 1 when something is a problem.
    Explain {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Every way of reaching this cluster from the Mac (kubeconfig, context, routes, `*.localhost` names, LAN) in one
    /// list: what works, what is missing and the exact command that fixes each. Runs nothing itself; exits 1 when a
    /// path is missing. (`kube connect` is the psql shell, so this is `reach`.)
    Reach {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
        /// Also say what is needed to open the cluster to other devices on the LAN.
        #[arg(long)]
        lan: bool,
    },
    /// Run a service you usually need next to your app, with its usual port on 127.0.0.1 and a connection string: `fluxctl kube add postgres`.
    /// Postgres, Redis, MySQL, MongoDB, RabbitMQ, NATS, Mailpit (mail catcher) and Grafana. Data is kept on a volume.
    Add {
        #[command(flatten)]
        cluster: KubeArgs,
        #[arg(value_enum)]
        app: kube_apps::App,
    },
    /// Stop a service made by `kube add`; its data is kept unless `--delete-data`.
    Remove {
        #[command(flatten)]
        cluster: KubeArgs,
        #[arg(value_enum)]
        app: kube_apps::App,
        /// Also erase the volume.
        #[arg(long)]
        delete_data: bool,
    },
    /// Move the pods off a node before maintenance: shows the plan and, with `--yes`, runs `kubectl drain` (respects
    /// PodDisruptionBudgets, never deletes pods without a controller). The node stays cordoned until `kube uncordon`.
    /// `fluxctl kube drain dev-a1 --cluster dev`, then add `--yes`.
    Drain(kube_drain::DrainArgs),
    /// Let pods onto a drained node again: `fluxctl kube uncordon dev-a1 --cluster dev`.
    Uncordon(kube_drain::UncordonArgs),
    /// Open the cluster's API to other machines on one private network. Opt-in: nothing is exposed without `--yes`.
    Lan {
        #[command(subcommand)]
        command: KubeLanCommand,
    },
    /// Make `*.cluster.local` Service names resolve on this Mac through the cluster's DNS (writes /etc/resolver with sudo).
    Resolver {
        #[command(subcommand)]
        command: KubeResolverCommand,
    },
    /// Kairon (Kubernetes-native VM orchestration) on this cluster: `install`, `auto`, `status`, `upgrade`, `uninstall`, `selftest`. The pinned
    /// chart and kaironctl are verified; the k3s VM is the control plane and FluxVM hosts are the Kairon nodes.
    Kairon(kube_kairon::KaironArgs),
    /// A port-forward that stays: give a Service a port on 127.0.0.1 and a `.localhost` name, kept open by `kube
    /// supervise` across pod restarts. `fluxctl kube forward web` (80 -> 8080), `--list`, `--remove`.
    Forward {
        #[command(flatten)]
        cluster: KubeArgs,
        /// The Service to forward to.
        #[arg(required_unless_present = "list")]
        service: Option<String>,
        #[arg(long, default_value = "default")]
        namespace: String,
        /// The port on this Mac, as a second argument: `fluxctl kube forward web 8080` (same as `--local 8080`).
        #[arg(conflicts_with = "list")]
        port: Option<u16>,
        /// Which of the Service's ports, when it has several.
        #[arg(long)]
        service_port: Option<u16>,
        /// The port on this Mac (default: the Service's port, or 8000 more when that is below 1024).
        #[arg(long)]
        local: Option<u16>,
        /// Stop forwarding the Service.
        #[arg(long, conflicts_with = "list")]
        remove: bool,
        /// Show what is forwarded.
        #[arg(long)]
        list: bool,
    },
    /// Save a database's contents to a file on the Mac, so a cluster can be rebuilt without losing the data:
    /// `fluxctl kube db-backup postgres` (also mysql, mongodb). The file is private and never overwritten.
    DbBackup {
        #[command(flatten)]
        cluster: KubeArgs,
        app: kube_apps::App,
        /// Where to write it (default `APP-<time>.sql` in the current directory).
        file: Option<std::path::PathBuf>,
    },
    /// Load a file made by `db-backup` into the app, replacing what it holds.
    DbRestore {
        #[command(flatten)]
        cluster: KubeArgs,
        app: kube_apps::App,
        file: std::path::PathBuf,
    },
    /// A database shell inside the pod, with nothing to install on the Mac: `fluxctl kube connect postgres` (psql), redis, mysql, mongodb.
    Connect {
        #[command(flatten)]
        cluster: KubeArgs,
        #[arg(value_enum)]
        app: kube_apps::App,
    },
    /// Open a published service in your browser: `fluxctl kube open mailpit` (uses `http://mailpit.localhost` while supervise runs).
    Open {
        #[command(flatten)]
        cluster: KubeArgs,
        /// The service name, or namespace/name.
        service: String,
    },
    /// The services `kube add` can run, which of them are running, and the apps you started with `kube run`.
    Apps {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Only your apps that match `KEY=VALUE`: name, namespace, state (running, starting, stopped, problem), image or label
        /// (`label=team` or `label=team=ios`; set with `kube run --label`). Repeatable; all must match.
        #[arg(short = 'f', long = "filter", value_name = "KEY=VALUE")]
        filter: Vec<String>,
    },
    /// Docker-style apps on the cluster: `run IMAGE`, `rm`, `shell`, `scale`, `rollout undo`, `expose`. Logs: `kube logs APP -f`;
    /// a local port: `kube forward APP`; the list: `kube apps`.
    #[command(flatten)]
    App(kube_app_cmd::AppCommand),
    /// Secrets, ConfigMaps, certificates, events and CPU/memory: `secrets`, `config`, `certs`, `events`, `top`.
    #[command(flatten)]
    Ops(kube_ops::OpsCommand),
    /// k3s upgrade (plan, backup first) and nodes: `upgrade`, `node`.
    #[command(flatten)]
    Lifecycle(kube_upgrade::LifecycleCommand),
    /// Rebuild an image whenever a file in a directory changes, copy it into the cluster and restart the deployment.
    Dev {
        #[command(flatten)]
        cluster: KubeArgs,
        /// The image the deployment runs, for example `app:dev`. Use a tag other than `latest` so it is not pulled.
        #[arg(long = "app-image")]
        app_image: String,
        /// The deployment to restart.
        #[arg(long)]
        deployment: String,
        #[arg(long, default_value = "default")]
        namespace: String,
        /// The directory to watch and build from.
        #[arg(long, default_value = ".")]
        dir: std::path::PathBuf,
        /// The build command, run with `sh -c` in the directory; default is `docker build -t IMAGE DIR`.
        #[arg(long)]
        build: Option<String>,
        /// Build, load and restart once, then stop.
        #[arg(long)]
        once: bool,
    },
    /// Copy a directory into a running pod every time a file changes, so an app reloads in about a second with no image
    /// build: `fluxctl kube sync web --dir . --to /app`. For interpreted apps and static sites; compiled ones want `kube dev`.
    Sync {
        #[command(flatten)]
        cluster: KubeArgs,
        /// `deploy/NAME` (or just `NAME`), `pod/NAME`, `statefulset/NAME` or `daemonset/NAME`.
        target: String,
        #[arg(long, default_value = "default")]
        namespace: String,
        /// The container, when the pod has several.
        #[arg(long)]
        container: Option<String>,
        /// The directory to watch and copy.
        #[arg(long, default_value = ".")]
        dir: std::path::PathBuf,
        /// Where to put it in the pod (an absolute path; created if missing).
        #[arg(long)]
        to: String,
        /// A command to run in the pod after each copy, for example `kill -HUP 1`.
        #[arg(long)]
        then: Option<String>,
        /// Copy once, then stop.
        #[arg(long)]
        once: bool,
    },
    /// Make `https://<service>.localhost` work: create a local certificate authority and print the one command that makes
    /// this Mac trust it. Nothing is trusted until you run that command (or pass `--install`).
    Trust {
        /// Run the trust command now (asks for your password).
        #[arg(long)]
        install: bool,
        /// Trust the CA in the booted iOS/iPadOS simulators instead (`xcrun simctl keychain booted add-root-cert`). Changes
        /// only the simulators, never this Mac, so it asks for no password.
        #[arg(long, conflicts_with = "install")]
        simulator: bool,
    },
    /// Reach pod and Service addresses (10.42.0.0/16, 10.43.0.0/16) from this Mac: prints the two `route` commands that
    /// send them through the cluster VM, and runs them with `--install` (asks for your password). The VM's address can
    /// change when it restarts; run it again if they stop answering.
    Route {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Run the route commands now (asks for your password).
        #[arg(long)]
        install: bool,
        /// Show (or, with `--install`, run) the commands that take the routes out again.
        #[arg(long)]
        remove: bool,
    },
    /// Open a service to your phone or another computer on this Wi-Fi: prints an address and a QR code, and closes on Ctrl-C
    /// or after `--minutes`. Only private-network addresses are let in.
    Share {
        #[command(flatten)]
        cluster: KubeArgs,
        /// The service, as shown by `kube services`: `web`, or `shop/web` when a name is in several namespaces.
        service: String,
        /// The port to open on the network (default: any free one).
        #[arg(long)]
        port: Option<u16>,
        /// How long to stay open (1 to 480).
        #[arg(long, default_value_t = 60)]
        minutes: u64,
    },
    /// What changed in the cluster between two checkpoints, or since one: objects added, removed or changed (images,
    /// replicas, spec), without starting anything. `A` defaults to the newest checkpoint, `B` to `now`.
    Diff {
        #[command(flatten)]
        cluster: KubeArgs,
        /// A checkpoint label, or `now`.
        a: Option<String>,
        /// A checkpoint label, or `now`.
        b: Option<String>,
    },
    /// Give space freed inside the cluster VM back to the Mac (TRIM). Refuses, with the reason, when the VM's disk does
    /// not pass discards through to the host.
    Trim {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Every checkpoint, newest first, with what changed since the one before it: git log for the cluster.
    Timeline {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// The cluster follows your git branch: a `post-checkout` hook saves the cluster for the branch you leave and puts back the
    /// one saved for the branch you enter (about 10 s), so each branch has its own databases and deployed state.
    Git {
        #[command(subcommand)]
        command: KubeGitCommand,
    },
    /// Make a program on this Mac a Service in the cluster: pods call `NAME:PORT` and reach this Mac's 127.0.0.1:PORT (a model
    /// server on the Mac's GPU, Postgres.app, a dev server you are debugging). Runs until Ctrl-C; only the VM's network can use it.
    Host {
        #[command(flatten)]
        cluster: KubeArgs,
        /// The Service name pods will use.
        #[arg(value_name = "SERVICE")]
        service: String,
        /// The port on this Mac (and the Service's port).
        port: Option<u16>,
        /// The namespace for the Service.
        #[arg(long, short = 'n', default_value = "default")]
        namespace: String,
        /// Remove a Service left behind by an earlier run instead of starting one.
        #[arg(long)]
        remove: bool,
    },
    /// One line for your shell prompt, such as `⎈ dev 12/12` or `⎈ dev 💤`. It reads what `kube supervise` last saw, so it is
    /// instant and never wakes the cluster; it prints nothing when that is missing or older than a few minutes.
    Prompt {
        #[arg(long, default_value = kube_host::DEFAULT_NAME)]
        name: String,
        /// No symbols: `k8s dev 10/12 !2`.
        #[arg(long)]
        plain: bool,
        /// Print the setup lines for a shell (starship, zsh, bash or fish) instead of the status.
        #[arg(long, value_name = "SHELL")]
        snippet: Option<String>,
    },
    /// Build everything a project needs from `fluxvm-kube.yaml`: the cluster, images, apps, manifests and forwards. Run it
    /// again and nothing changes. The file's settings win over the flags.
    Start {
        #[command(flatten)]
        cluster: KubeArgs,
        /// The project file, or an https:// address of one (which needs --yes: it runs what the file says).
        #[arg(long, default_value = "fluxvm-kube.yaml")]
        file: String,
        /// Go ahead with a project fetched from an address, after reading what it will do.
        #[arg(long)]
        yes: bool,
    },
    /// The cluster's state as a menu-bar item for SwiftBar or xbar (`--plugin` prints the plugin file to save as
    /// `fluxvm-kube.30s.sh` in their plugin folder).
    Menubar {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Print the plugin script instead of the menu.
        #[arg(long)]
        plugin: bool,
    },
    /// Print the images the cluster is running as `name:tag@sha256:...`, so the same bytes run everywhere. Paste them
    /// into a manifest or a `kube start` project. System pods are left out unless `--all`.
    Pin {
        #[command(flatten)]
        cluster: KubeArgs,
        #[arg(long)]
        all: bool,
    },
    /// Copy a file or directory between this Mac and a pod: `kube cp ./site web:/usr/share/nginx/html`, or
    /// `kube cp web:/var/log ./logs`. The pod side is `NAME:/absolute/path` (also `pod/NAME`, `statefulset/NAME`).
    Cp {
        #[command(flatten)]
        cluster: KubeArgs,
        /// A Mac path or `NAME:/path` in a pod.
        src: String,
        /// A directory: on the Mac, or `NAME:/dir` in a pod (created if missing).
        dst: String,
        #[arg(long, default_value = "default")]
        namespace: String,
        /// The container, when the pod has several.
        #[arg(long)]
        container: Option<String>,
    },
    /// The logs of every pod behind a workload in one stream, each line tagged with its pod (`-f` follows).
    Logs {
        #[command(flatten)]
        cluster: KubeArgs,
        /// `NAME` or `deploy/NAME`, `statefulset/NAME`, `daemonset/NAME`, `pod/NAME`.
        target: String,
        #[arg(long, default_value = "default")]
        namespace: String,
        /// One container; by default all of them.
        #[arg(long)]
        container: Option<String>,
        /// Only lines newer than this, for example `10m`.
        #[arg(long)]
        since: Option<String>,
        /// Lines per pod to start from.
        #[arg(long, default_value_t = 50)]
        tail: u32,
        /// Keep streaming.
        #[arg(short, long)]
        follow: bool,
        /// The previous container, after a restart.
        #[arg(long)]
        previous: bool,
        #[arg(long)]
        timestamps: bool,
    },
    /// One screen about the cluster, like `docker ps`: its state, failing pods, the apps and forwards on this Mac, the names
    /// that work and the checkpoints.
    Ps(KubeArgs),
    /// Check what goes wrong for a cluster on a Mac (VPN, DNS, disk, clock, failing pods) and print the fix for each.
    Doctor {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Make the safe repairs inside the VM (remove unused images, restart its resolver, step its clock), then check again.
        #[arg(long)]
        fix: bool,
        /// Also audit the server against the k3s CIS profile (read-only; `kube addons config --cis` writes it).
        #[arg(long)]
        cis: bool,
    },
    /// Make this cluster the current `kubectl` context in ~/.kube/config (`fluxctl kube up` adds it without switching).
    Use(KubeArgs),
    /// Print `export KUBECONFIG=…` for this cluster (`eval "$(fluxctl kube env)"`).
    Env(KubeArgs),
    /// Stop the forward and the VM. `--purge` also deletes the VM, the cluster's state and the kubeconfig.
    Down {
        #[command(flatten)]
        cluster: KubeArgs,
        #[arg(long)]
        purge: bool,
    },
    /// Save the running cluster as it is, memory included, under a label. A single-node cluster only.
    Checkpoint {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Lowercase letters, digits and dashes, for example `before-upgrade`.
        label: String,
    },
    /// Put the cluster back as a checkpoint saved it: every object and running pod, in seconds. Waits until the API answers.
    /// Given a k3s backup instead (a name from `kube backups`, a path, or --latest), it replaces the cluster's datastore
    /// from that backup after verifying it and saving the current state; that one needs --yes.
    Restore {
        #[command(flatten)]
        cluster: KubeArgs,
        /// A checkpoint label, or a backup (name ending in .tar.gz, or a path).
        #[arg(required_unless_present = "latest")]
        label: Option<String>,
        /// Restore the newest backup of the k3s cluster.
        #[arg(long, conflicts_with = "label")]
        latest: bool,
        /// With a backup: the k3s cluster (`kube cluster`) to restore into (default: `default`, or the only one).
        #[arg(long = "k3s-cluster", value_name = "NAME")]
        k3s_cluster: Option<String>,
        /// With a backup: confirm that the cluster's state is replaced.
        #[arg(long, short = 'y')]
        yes: bool,
        /// With a backup: print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Back up the k3s cluster's state (`kube cluster`) to a verified file: `fluxctl kube backup`. Scheduled backups are on
    /// by default for new clusters. Subcommands: verify, prune, schedule, run-due. See docs/kube-backups.md.
    Backup(kube_backups::BackupArgs),
    /// List the k3s cluster's backups with their age and size.
    Backups {
        #[arg(long)]
        cluster: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the cluster's checkpoints as JSON, newest first.
    Checkpoints {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Save a checkpoint, run a command against this cluster, and keep the checkpoint: `fluxctl kube try -- kubectl apply -f app.yaml`.
    /// `fluxctl kube undo` then puts the cluster back as it was, running pods included. The command's exit code is passed on.
    Try {
        #[command(flatten)]
        cluster: KubeArgs,
        /// How many `try-` checkpoints to keep; older ones are deleted.
        #[arg(long, default_value_t = 5)]
        keep: usize,
        /// The command and its arguments, after `--`.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Find which automatic checkpoint is the first one where a command fails, like `git bisect`: `fluxctl kube bisect -- kubectl wait --for=condition=available deploy/web --timeout=20s`.
    /// It restores checkpoints (about 4 for 16), so it saves the cluster as it is now and puts that back at the end.
    Bisect {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Leave the cluster at the last tested checkpoint instead of putting it back.
        #[arg(long)]
        stay: bool,
        /// The test command and its arguments, after `--`: passes on exit code 0.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Mark the cluster as it is now as the known-good state (replaces the previous one). `fluxctl kube reset` returns to it.
    Golden {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Put the cluster back to the golden state in seconds; the golden state is kept for the next reset.
    Reset {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Run a command several times, resetting to the golden state before each run, and report which runs failed: `fluxctl kube matrix --runs 10 -- ./e2e.sh`.
    /// Exits non-zero if any run failed.
    Matrix {
        #[command(flatten)]
        cluster: KubeArgs,
        /// How many runs.
        #[arg(long, default_value_t = 5)]
        runs: usize,
        /// The command and its arguments, after `--`: passes on exit code 0.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Break the cluster on purpose, see whether your app copes, and put it back: `fluxctl kube chaos kill-pod --check "curl -fs localhost:30080"`.
    /// It saves a checkpoint first and restores it at the end (unless `--no-restore`).
    Chaos {
        #[command(flatten)]
        cluster: KubeArgs,
        /// What to break: delete a random pod, stop k3s (the control plane and kubelet), or fill the disk.
        #[arg(value_enum)]
        scenario: kube_chaos::Scenario,
        /// Seconds to leave it broken before checking.
        #[arg(long, default_value_t = 20)]
        hold: u64,
        /// A command run after the hold; exit 0 means the app coped. KUBECONFIG is set.
        #[arg(long)]
        check: Option<String>,
        /// Leave the cluster as the failure left it, after undoing the fault where it can be undone, instead of restoring the checkpoint.
        #[arg(long)]
        no_restore: bool,
    },
    /// Put the cluster back to before the last `kube try`, and forget that checkpoint (run it again to go one step further back).
    Undo {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Delete a checkpoint.
    CheckpointRm {
        #[command(flatten)]
        cluster: KubeArgs,
        label: String,
    },
    /// Keep the VM running and the API port answering until stopped (what the LaunchAgent runs).
    Supervise {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Seconds between health checks.
        #[arg(long, default_value_t = 30)]
        every: u64,
        #[command(flatten)]
        flags: kube_host::SuperviseFlags,
    },
    /// Install Envoy Gateway on a cluster made by `kube up` (what `kube expose` runs when it is missing).
    #[command(hide = true)]
    InstallGateway {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Save the running cluster and stop its VM, so it costs no CPU or memory. Single-node clusters only.
    Sleep {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Bring a sleeping cluster back as it was. `kube supervise` does this by itself on the first kubectl call.
    Wake {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// List the cluster's node-port services and whether each is reachable on 127.0.0.1 (JSON).
    Services {
        #[command(flatten)]
        cluster: KubeArgs,
    },
    /// Copy images into every node's containerd, from the Docker CLI (`docker save`, so build them with `fluxctl docker`
    /// first) or from a `docker save` archive. Use a tag other than `:latest`, which Kubernetes pulls again by default.
    Load {
        #[command(flatten)]
        cluster: KubeArgs,
        /// Images to copy, for example `app:dev`.
        images: Vec<String>,
        /// Import this archive instead of running `docker save`.
        #[arg(long, value_name = "FILE")]
        archive: Option<std::path::PathBuf>,
    },
    /// Download k3s, its air-gap images and the installer into DIR (checked against the release's SHA-256 list), for
    /// `fluxctl kube up --offline DIR`.
    Fetch {
        dir: std::path::PathBuf,
        /// A k3s release such as v1.31.4+k3s1 (default: the stable channel).
        #[arg(long)]
        k3s_version: Option<String>,
    },
    /// Run `supervise` as a LaunchAgent of the logged-in user: starts at login, restarts if it exits.
    Agent {
        #[command(subcommand)]
        command: KubeAgentCommand,
    },
    /// The one k3s cluster lifecycle, on a Mac (Apple Virtualization, arm64) or Linux (QEMU/KVM): one persistent VM per
    /// node, checksum-verified k3s, pinned SSH host key, join, tunnel, upgrade, datastore backup/restore and recovery from
    /// ownership labels. Multi-node clusters and Rosetta need the Mac backend. `apple` is the old name of this group.
    /// See docs/kubernetes-unified.md.
    #[command(alias = "apple")]
    Cluster {
        #[command(subcommand)]
        command: kube_apple::AppleCommand,
    },
}

#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum KubeAgentCommand {
    /// Write ~/Library/LaunchAgents/dev.zyvor.fluxvm.kube.plist with these options and load it.
    Install {
        #[command(flatten)]
        cluster: KubeArgs,
        #[command(flatten)]
        flags: kube_host::SuperviseFlags,
        #[command(flatten)]
        launchd: kube_host::LaunchdFlags,
    },
    /// Unload and delete it.
    Uninstall,
    /// Whether it is installed and loaded, its pid and last exit code, as JSON.
    Status,
    /// One LaunchAgent per worker VM that restarts just that worker when it stops, without the cluster supervisor. Opt-in;
    /// it stands down while the supervisor runs, the cluster sleeps, or the Mac is locked.
    Node {
        #[command(subcommand)]
        command: kube_node_agent::NodeAgentCommand,
    },
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Write ~/Library/LaunchAgents/dev.zyvor.fluxvm.plist (with the global --config, if given) and load it.
    /// Refuses when Homebrew manages the daemon (`brew services`) or something already listens on `listen`.
    Install {
        /// Install even if Homebrew manages a FluxVM service here or the address is already in use.
        #[arg(long)]
        force: bool,
        /// After installing, plan (or with --apply, perform) the publication of Studio: `gateway` (Kubernetes Gateway API)
        /// or `proxy` (Caddy/nginx). This is `fluxctl studio publish`; its options (--host, --apply, --yes, ...) follow.
        #[arg(long, value_enum, env = "STUDIO_EXPOSE")]
        expose: Option<expose::ExposeMode>,
        #[command(flatten)]
        publish: studio_publish::PublishArgs,
    },
    /// Legacy printer; `fluxctl studio publish` is the supported way and applies the same things. Prints, and never applies, ready-to-review manifests for exposing Studio beyond this machine: `gateway` is a
    /// Kubernetes Gateway API Gateway + HTTPRoute + Service + EndpointSlice to this node with the host firewall
    /// rule; `proxy` is a Caddy and an nginx reverse-proxy block with TLS. Nothing secret is generated or embedded.
    /// Read docs/public-access.md first: Studio controls VMs.
    Expose {
        #[arg(value_enum)]
        mode: expose::ExposeMode,
        #[command(flatten)]
        args: expose::ExposeArgs,
    },
    /// Unload and delete it.
    Uninstall,
    /// Whether it is installed and running.
    Status,
}

#[derive(Subcommand)]
enum McpCommand {
    /// Serve FluxVM tools over MCP stdio. Talks to the daemon over REST
    /// (`--server`/`FLUXVM_URL`, the current context, else `listen` from
    /// the config). Read tools only, unless `--allow-write`.
    Serve {
        /// Also offer tools that change state (VM power, packet capture).
        #[arg(long)]
        allow_write: bool,
    },
    /// Register `fluxctl mcp serve` with an MCP client (Claude Code, Cursor, Claude Desktop, Codex, VS Code,
    /// Windsurf, Gemini CLI) by editing its config file. `--server`, `--context` and `--config` are carried over.
    Install {
        #[arg(value_enum)]
        client: mcp_install::Client,
        /// Write the project's config in the current directory instead of the user-wide one.
        #[arg(long)]
        project: bool,
        /// Let the client use write tools (VM power, input, sign-in, snapshots).
        #[arg(long)]
        allow_write: bool,
        /// Also store `--server-token` in the config file (plain text).
        #[arg(long)]
        with_token: bool,
        /// Server name in the client's config.
        #[arg(long, default_value = "fluxvm")]
        name: String,
        /// Print the entry and the file it would go in without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove the entry added by `mcp install`.
    Uninstall {
        #[arg(value_enum)]
        client: mcp_install::Client,
        #[arg(long)]
        project: bool,
        #[arg(long, default_value = "fluxvm")]
        name: String,
    },
    /// Which clients have FluxVM configured.
    Status {
        #[arg(long)]
        project: bool,
        #[arg(long, default_value = "fluxvm")]
        name: String,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Bootstrap, enroll and inspect the FluxMesh personal cloud.
    Cloud(cloud::CloudArgs),
    /// Start the FluxVM control-plane daemon (REST API).
    Serve,
    /// Open FluxVM Studio, the daemon's web UI (`/console/`): machines, sandboxes, agents, network policy, images, host.
    /// The page asks for the API token itself; it is never put in the URL. Opens a browser on macOS, and on Linux when
    /// a desktop session is present (`DISPLAY` or `WAYLAND_DISPLAY`).
    Dashboard {
        /// Only print the URL.
        #[arg(long)]
        no_open: bool,
    },
    /// Start here: check this computer, start the daemon if it is not running, create a Kubernetes cluster
    /// (`kube up`) and say what to type next. Safe to run again; `--dry-run` shows the steps and changes nothing.
    Quickstart {
        /// Name of the cluster (default: the one `kube up` uses).
        #[arg(long)]
        name: Option<String>,
        /// The local port for the cluster's API (default 6443). Use it when another program already holds 6443.
        #[arg(long)]
        api_port: Option<u16>,
        /// Print the steps without doing them.
        #[arg(long)]
        dry_run: bool,
    },
    /// Run `fluxctl serve` as a launchd LaunchAgent of the logged-in user (macOS): started at login, restarted if it
    /// exits.
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Studio logins (username and password) for people who open the web UI: add, list, remove, change a password.
    /// The password is read from a hidden prompt or from stdin, never from an argument or the environment.
    /// There is no default account or password: create the first one with `fluxctl user add NAME --role admin`
    /// on the machine that runs FluxVM (docs/public-access.md#first-sign-in).
    User {
        #[command(subcommand)]
        command: user_cmd::UserCommand,
    },
    /// API tokens (`[[auth.tokens]]` in the config): list names, create, rotate, revoke. A new value is printed once to
    /// stdout and never again; the config is rewritten atomically (mode 0600, comments kept). The daemon reads tokens
    /// only at start, so restart it afterwards (docs/studio-access.md#api-tokens).
    Token {
        #[command(subcommand)]
        command: token_cmd::TokenCommand,
    },
    /// Make Studio reachable by other people in one idempotent, reversible command: sign-in, TLS, a Gateway API route or
    /// a Caddy/nginx proxy, a persistent firewall table and a service token for machine clients. `publish` prints the
    /// plan (dry-run) and `--apply` performs it; `status` checks it; `unpublish` reverses exactly what was recorded.
    /// Read docs/public-access.md: Studio controls virtual machines.
    Studio {
        #[command(subcommand)]
        command: studio_publish::StudioCommand,
    },
    /// Run `fluxvm-agent node` (the fleet heartbeat that registers this Mac with a central registry, or with Kairon) as its
    /// own launchd LaunchAgent, next to the daemon's.
    NodeAgent {
        #[command(subcommand)]
        command: node_agent::NodeAgentCommand,
    },
    /// The privileged helper LaunchAgents: `vmnet` (the vmnet broker) and `usb` (USB access). `install` checks the signature
    /// first and says what will not work; `status` reports loaded state and whether the entitlement can be honoured.
    HelperAgent {
        #[command(subcommand)]
        command: helper_agent::HelperAgentCommand,
    },
    /// Ready-made things to run: a dev database, a website, a CI runner, a private registry, monitoring. Each prints
    /// where to open it, where its credentials are, a backup schedule and how to uninstall. See docs/recipes.md.
    Recipe {
        #[command(subcommand)]
        command: recipes::RecipeCommand,
    },
    /// Gateway API on Envoy Gateway: `expose` a Service in one command (and `unexpose`, `list`), or `publish` a listener to 127.0.0.1, `explain` one request step by step (dns, tcp, tls, http,
    /// backend), `check` a file of such probes, `inspect` an HTTPRoute, and a `demo`. Install Envoy Gateway with
    /// `kube cluster create --addons envoy-gateway`. Ported from Zyvor Setura. See docs/gateway.md.
    Gateway {
        #[command(subcommand)]
        command: gateway::GatewayCommand,
    },
    /// Everything Apple-silicon in one place: `apple status` (this Mac, macOS instances n of 2, templates, k3s, the fleet, and what
    /// to do next), `apple quickstart`, `apple cheatsheet`. See docs/mac-ux.md.
    Apple(mac_ux_status::AppleArgs),
    /// Several Macs as one fleet over SSH: `up user@host...` installs FluxVM (pinned, checksum-verified), starts the daemon,
    /// enrolls the node and optionally prepares k3s; plus `status`, `exec`, `upgrade`, `remove`, `doctor`, and `apply` for an
    /// inventory file. `--dry-run` shows the ssh commands. See docs/mac-fleet-quickstart.md.
    MacFleet {
        #[command(subcommand)]
        command: mac_fleet::MacFleetCommand,
    },
    /// A cluster of FluxVM machines, the k3s way: `cluster init` on the server (prints one join command), `cluster join URL`
    /// on every other machine, `cluster add user@host` to bring Linux hosts in over SSH, `cluster nodes | token | remove`, and
    /// optional add-ons (`cluster addon k3s`). Built on the fleet central, not on Kubernetes. See docs/cluster-quickstart.md.
    Cluster {
        #[command(subcommand)]
        command: cluster::ClusterCommand,
    },
    /// Display status. With no id: Cilium-style host panel. With an id:
    /// that VM's record (machinectl `status`/`show`).
    Status {
        /// Print host binary / kernel paths (host panel only).
        #[arg(long, short = 'v')]
        verbose: bool,
        /// VM id — when set, print that VM instead of the host panel.
        #[arg(value_parser = output::parse_vm_ref)]
        id: Option<Uuid>,
    },
    /// Offline checks of the host config file (`config check`): unknown or misplaced keys, values that cannot work,
    /// settings that quietly weaken a protection.
    Config {
        #[command(subcommand)]
        command: config_check::ConfigCommand,
    },
    /// Check your whole setup and fix what is safe: this machine (virtualization, disk, heat, login session), the daemon,
    /// the docker context, registry logins, Kubernetes, a Mac fleet (`-f`), the gateway add-on, and offer a support bundle
    /// when something is red. One green/yellow/red line each, with the exact next command. `--fix` applies the safe fixes;
    /// `--json` is for Studio. Exits 1 when something is red.
    Doctor {
        /// Check only this machine's prerequisites and skip the daemon check, for a host before FluxVM is installed
        /// (what `scripts/preflight.sh` runs).
        #[arg(long)]
        host_only: bool,
        /// Repair what is safe to repair on its own: point MCP client entries whose `fluxctl` path was removed (a
        /// versioned Homebrew path left by `brew upgrade`) at the current one, keeping their other settings. Nothing else
        /// is changed; without this flag doctor never writes.
        #[arg(long)]
        fix: bool,
        #[command(flatten)]
        more: setup_doctor_cmd::More,
    },
    /// Daemon liveness probe. Hits `GET /healthz` on `listen` (no auth).
    Healthz,
    /// Daemon readiness probe. Hits `GET /readyz` on `listen` (no auth).
    Readyz,
    /// Prometheus text metrics from the running daemon (`GET /metrics`).
    Metrics {
        /// Bearer token when `auth.require` is on (also `FLUXVM_TOKEN`).
        #[arg(long, env = "FLUXVM_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },
    /// Create a VM from a JSON spec file, or on the `vz` backend from `--name` and `--image` plus `apple.*` flags
    /// (`--guest`, `--display`, `--rosetta`, `--provision-*`, ...); flags override a `--spec` file's fields.
    Create(create::CreateArgs),
    /// List VMs. `-l env=dev,team!=x,gpu` filters by label selector.
    List {
        #[arg(short = 'l', long = "selector")]
        selector: Option<String>,
        /// Also list the container warm pool's waiting VMs.
        #[arg(long)]
        all: bool,
    },
    /// Get a VM by id.
    Get {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Relaunch a Stopped VM from its existing disk (skips image
    /// clone/cloud-init reseed — see VmManager::start). `-l` for bulk.
    Start {
        #[command(flatten)]
        target: Target,
    },
    /// Stop a VM, or every VM matching `-l`.
    Stop {
        #[command(flatten)]
        target: Target,
    },
    Pause {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    Resume {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Save a QEMU VM's RAM/CPU/device state and stop it; `start` resumes.
    /// See docs/hibernation.md.
    Hibernate {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// VMM Guard: exec allow-list, signed virtual-patch rule packs, policy status. Runs
    /// `fluxvm-guard` on this host (root + BPF-LSM); with `--server` only `guard status <vm>`.
    /// See docs/host-hardening.md.
    #[command(trailing_var_arg = true)]
    Guard {
        #[arg(allow_hyphen_values = true, required = true)]
        args: Vec<String>,
    },
    /// Collect an incident bundle: QMP state, cgroup and PSI, console log,
    /// network and eBPF state, optionally a packet capture and a guest memory
    /// dump (kept on the host). See docs/diagnostics-bundle.md.
    Incident {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Seconds of packet capture on the VM's dataplane interface (0-30).
        #[arg(long, default_value_t = 0)]
        pcap_seconds: u32,
        /// tcpdump filter for the capture.
        #[arg(long, default_value = "")]
        pcap_filter: String,
        /// Dump guest memory (QEMU, ELF); the guest is paused while it is written.
        #[arg(long)]
        memory_dump: bool,
        /// Keep tokens, passwords and cloud-init files instead of fingerprinting them.
        #[arg(long)]
        no_redact: bool,
        /// Console log lines to include (default 2000).
        #[arg(long)]
        log_lines: Option<usize>,
        /// Write the bundle (tar.gz) here once collected.
        #[arg(long = "out")]
        output: Option<PathBuf>,
    },
    /// Delete a VM, or every VM matching `-l` (needs `--yes` for bulk).
    Delete {
        #[command(flatten)]
        target: Target,
    },
    /// Stop (graceful, then forced) and start again. REST:
    /// `POST /v1/vms/{id}/restart`. `-l` for bulk.
    Restart {
        #[command(flatten)]
        target: Target,
    },
    /// Set or remove VM labels: `key=value` sets, `key-` removes. REST:
    /// `PATCH /v1/vms/{id}` with `{"labels": {...}}`.
    Label {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(required = true, value_parser = parse_label_edit)]
        labels: Vec<(String, Option<String>)>,
    },
    /// Rename a VM (catalog images use `rename`). REST:
    /// `PATCH /v1/vms/{id}` with `{"name": "..."}`.
    RenameVm {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        new_name: String,
    },
    /// Copy a stopped VM into a new VM and start it (disk flattened, fresh MAC,
    /// own host ports for its forwards, labels kept). REST: `POST /v1/vms/{id}/clone` `{"name": "..."}`.
    CloneVm {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        new_name: String,
    },
    /// Fork a running VM (flux-vm, or a vz Linux guest on apple.usernet or no network) into N
    /// running copies from one saved state. REST: `POST /v1/vms/{id}/fork` `{"count": N}`.
    ForkVm(ForkArgs),
    /// Block until a VM reaches a state: `running`, `stopped`, `paused`,
    /// `failed`, `ip` (running, with an address `ssh` can use), or `agent`
    /// (guest agent answers a ping, so only for images that carry the agent). `running` does not mean it has booted.
    Wait {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long = "for", default_value = "running", value_parser = ["running", "stopped", "paused", "failed", "ip", "agent"])]
        for_state: String,
        /// Give up after this many seconds (exit non-zero).
        #[arg(long, default_value_t = 120)]
        timeout: u64,
    },
    /// Alias for `delete` (machinectl `terminate`).
    #[command(hide = true)]
    Terminate {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Freeze every process in the VM's cgroup via the cgroup v2 freezer
    /// (`cgroup.freeze`) — a kernel-level stop that works even if the VMM's
    /// own control socket is unresponsive, unlike `pause` (QMP/API-level
    /// vCPU stop, tracked as the VM's `Paused` status). REST equivalent:
    /// `POST /v1/vms/{id}/freeze`. See docs/operations.md's "Resource
    /// control (cgroup v2)" section.
    Freeze {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Thaw a VM previously frozen with `freeze`. REST equivalent:
    /// `POST /v1/vms/{id}/thaw`.
    Thaw {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Report whether a VM's cgroup is currently frozen. REST equivalent:
    /// `GET /v1/vms/{id}/frozen`.
    Frozen {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Apply cgroup v2 resource-control settings to a running VM — CPU
    /// quota, memory limit, I/O weight, max PIDs, and/or host CPU pinning.
    /// REST equivalent: `POST /v1/vms/{id}/resources`. See
    /// docs/operations.md's "Resource control (cgroup v2)" section. Every
    /// flag is optional and, like the `ResourcePatch` body it becomes, only
    /// the fields you actually pass are touched — omitting a flag leaves
    /// that control untouched, it does not reset it. At least one flag is
    /// required; a bare `fluxctl resources <id>` with nothing to change is
    /// rejected rather than silently doing nothing.
    /// Alias `set-limit` matches machinectl.
    #[command(visible_alias = "set-limit")]
    Resources {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// CPU quota as a percentage of one core (150 = 1.5 cores).
        #[arg(long)]
        cpu_quota_percent: Option<u32>,
        /// Memory limit in bytes.
        #[arg(long)]
        memory_max_bytes: Option<u64>,
        /// I/O weight, 1-10000 (cgroup default: 100).
        #[arg(long)]
        io_weight: Option<u32>,
        /// Maximum number of PIDs allowed in the VM's cgroup.
        #[arg(long)]
        pids_max: Option<u64>,
        /// Host CPU cores to pin the VM to, in the same set syntax
        /// `cpuset.cpus` itself reads back, e.g. `0-3`, `0,2,4`, or
        /// `0-1,4-5`.
        #[arg(long)]
        cpuset_cpus: Option<String>,
    },
    /// Read back the VM's current cgroup cpuset pin. REST equivalent:
    /// `GET /v1/vms/{id}/cpuset`. Write via `resources --cpuset-cpus`.
    Cpuset {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Cgroup-derived resource metrics for a VM (CPU%, memory bytes, disk
    /// read/write). REST equivalent: `GET /v1/vms/{id}/stats`.
    Stats {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// PSI (Pressure Stall Information) for the VM's cgroup — cpu/memory/io
    /// some+full with avg10/60/300. REST equivalent:
    /// `GET /v1/vms/{id}/pressure`.
    Pressure {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Read or set the virtio-balloon of a running VM (flux-vm KVM engine, vz, or qemu created with `balloon`): memory
    /// taken from the guest and given back to the host. The guest keeps at least 256 MiB on vz and 64 MiB elsewhere;
    /// a size that would leave less is refused. REST: `GET|POST /v1/vms/{id}/balloon`.
    Balloon {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// MiB to take from the guest, not what it keeps (0 gives everything back). Omit to read the balloon.
        #[arg(long)]
        set_mib: Option<u64>,
    },
    /// Save a screenshot of a running vz VM's display (Linux or macOS guest)
    /// as a PNG. REST: `GET /v1/vms/{id}/screenshot`.
    Screenshot {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long = "out", default_value = "screen.png")]
        output: PathBuf,
        /// Scale down to this many pixels wide.
        #[arg(long)]
        max_width: Option<u32>,
    },
    /// Send keyboard and mouse input to a running vz VM's display, e.g.
    /// '{"action":"click","x":600,"y":400}' or '{"action":"key","key":"c","modifiers":["control"]}'.
    /// Coordinates are screenshot pixels. REST: `POST /v1/vms/{id}/input`.
    Input {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// JSON input actions, run in order.
        actions: Vec<String>,
        /// Type this text (US layout) after the actions; `\n` is Enter.
        #[arg(long)]
        text: Option<String>,
    },
    /// Per-VM guest sign-in kept in the host's login Keychain, typed into the
    /// guest's login screen on request. REST: `/v1/vms/{id}/signin`.
    Signin {
        #[command(subcommand)]
        command: SigninCommand,
    },
    /// Memory use of a VM's VMM process: PSS, private and shared pages, and
    /// balloon state. REST: `GET /v1/vms/{id}/memory`.
    Memory {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Day-2 hotplug of CPU, memory, NIC, or a virtiofs share onto a running
    /// VM. REST equivalents: `POST /v1/vms/{id}/hotplug/{cpu,memory,nic,share}`.
    Hotplug {
        #[command(subcommand)]
        command: HotplugCommand,
    },
    /// Save full VM state under a tag so a later `start-from-snapshot` can
    /// restore it. REST equivalent: `POST /v1/vms/{id}/snapshot`.
    Snapshot {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        tag: String,
    },
    /// List a VM's snapshots. REST: `GET /v1/vms/{id}/snapshots`.
    SnapshotList {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Delete one snapshot tag. REST: `DELETE /v1/vms/{id}/snapshots/{tag}`.
    SnapshotDelete {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        tag: String,
    },
    /// Export a VM's root disk to a standalone qcow2 (live VMs via a
    /// short-lived internal snapshot). Default destination:
    /// `<state_dir>/backups/<name>-<utc>.qcow2`. REST: `POST /v1/vms/{id}/backup`.
    /// Scheduled snapshots: label a VM `fluxvm.io/snapshot-every=6h`
    /// (optional `fluxvm.io/snapshot-keep=7`).
    Backup {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        dest: Option<PathBuf>,
        /// Name under `<state_dir>/backups` instead of `<name>-<utc>`.
        #[arg(long, conflicts_with = "dest")]
        name: Option<String>,
        #[arg(long, default_value_t = false)]
        compress: bool,
        /// Also back up data disks: `dest` becomes a directory of
        /// `root.qcow2` + `<disk>.qcow2`, consistent with each other.
        #[arg(long, default_value_t = false)]
        all_disks: bool,
        /// Freeze guest filesystems via the guest agent: auto (when it
        /// answers), required, or never.
        #[arg(long, default_value = "auto", value_parser = parse_quiesce)]
        quiesce: fluxvm_core::model::BackupQuiesce,
    },
    /// Backups under `<state_dir>/backups`, newest first. REST: `GET /v1/backups`.
    Backups,
    /// Delete a backup by name. REST: `DELETE /v1/backups/{name}`.
    BackupDelete { name: String },
    /// Restore a backup into a stopped VM in place (root and data disks).
    /// REST: `POST /v1/vms/{id}/restore-backup`.
    RestoreBackup {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        name: String,
    },
    /// Named, durable checkpoints of a running vz guest: create one, start new VMs from it
    /// any number of times, list, delete. REST: `/v1/vms/{id}/branches`, `/v1/branches[/{id}[/start]]`.
    Branch {
        #[command(subcommand)]
        command: BranchCommand,
    },
    /// Named VM specs: save once, create many. REST: `/v1/vm-templates[/{name}]`,
    /// `POST /v1/vm-templates/{name}/instantiate`.
    VmTemplate {
        #[command(subcommand)]
        command: TemplateCommand,
    },
    /// Named, versioned size classes (vCPUs, memory, limits) a VM can be created from with
    /// `create --instancetype NAME[:VERSION]`. REST: `/v1/instancetypes[/{name}]`.
    #[command(visible_alias = "it")]
    Instancetype {
        #[command(subcommand)]
        command: instancetype_cmd::InstancetypeCommand,
    },
    /// Device and firmware defaults (disk bus, NIC model, Secure Boot, TPM) a VM can be created with via
    /// `create --preference NAME`. REST: `/v1/preferences[/{name}]`.
    #[command(visible_alias = "pref")]
    Preference {
        #[command(subcommand)]
        command: instancetype_cmd::PreferenceCommand,
    },
    /// Verify object-storage backup chains and test-restore them; scheduled verify jobs. Exits 3 when a
    /// check finds a problem. See docs/backup-verify.md.
    BackupVerify {
        #[command(subcommand)]
        command: backup_verify_cmd::BackupVerifyCommand,
    },
    /// Named remote daemons (kubeconfig-style). With a current context set,
    /// VM verbs go to that server; `--context local` or `context unset`
    /// returns to local mode.
    Context {
        #[command(subcommand)]
        command: ContextCommand,
    },
    /// VM verbs under one noun: `vm rename`, `vm clone`, `vm fork` (the hyphenated `rename-vm`, `clone-vm`, `fork-vm` keep working).
    Vm {
        #[command(subcommand)]
        command: VmCommand,
    },
    /// Warm pool of up to two slot-bound macOS guests: enrol, checkout, return. REST: `/v1/macos-pool`.
    MacosPool {
        #[command(subcommand)]
        command: MacosPoolCommand,
    },
    /// Data disks (QEMU): list, attach, resize, detach. REST:
    /// `/v1/vms/{id}/disks[/{name}]`.
    Disk {
        #[command(subcommand)]
        command: DiskCommand,
    },
    /// Relaunch a VM from a previously saved snapshot tag. REST equivalent:
    /// `POST /v1/vms/{id}/start-from-snapshot`.
    StartFromSnapshot {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        tag: String,
    },
    /// Interactive guest login over vsock PTY (machinectl `login`/`shell`).
    /// The interactive login needs the guest agent (`agent.enabled` and an image that carries it); without one, use
    /// `ssh`. With a trailing command it runs that as `exec` does instead (machinectl `shell NAME cmd…`).
    #[command(visible_aliases = ["login", "shell"])]
    Console {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long, default_value_t = 80)]
        cols: u16,
        #[arg(long, default_value_t = 24)]
        rows: u16,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Attach to the VM's serial port (QEMU). No guest agent needed — shows
    /// bootloader/kernel output and a serial getty. Ctrl-] detaches. REST:
    /// websocket `GET /v1/vms/{id}/serial`.
    Serial {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Connect stdin/stdout to a vz VM's named console port (`apple.console_ports`, `/dev/virtio-ports/<name>` in the
    /// guest). Ctrl-] detaches. REST: websocket `GET /v1/vms/{id}/ports/{name}`.
    PortConnect {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        name: String,
    },
    /// Get started with one command. With a `fluxvm.toml` here (or SERVICES, `-f`, `--fleet`) it brings up that stack:
    /// create what is missing, start what is stopped, recreate what changed, in dependency order, and make the services
    /// reachable by name; naming a service brings up only it and what it depends on. With none of those it is for a new
    /// user: check this machine (KVM or Apple Virtualization, disk, memory, tools), reuse or start the daemon, create the
    /// default single-server k3s cluster (the same as `kube cluster create default`), wait until it is healthy and print
    /// the next three commands. Running it again on a healthy setup changes nothing and says so. In that setup only,
    /// `--dry-run` shows the plan and `--yes` does not ask; with a stack both are refused. See docs/up.md.
    Up {
        #[arg(short = 'f', long, default_value = "fluxvm.toml")]
        file: PathBuf,
        services: Vec<String>,
        #[command(flatten)]
        fleet: StackFleet,
        #[command(flatten)]
        setup: up::UpArgs,
        /// With --fleet: this node (overrides `placement.node`; also a drained one).
        #[arg(long, requires = "fleet")]
        node: Option<String>,
        /// With --fleet: only nodes with this label, `key=value` (added to `placement.labels`). Repeatable.
        #[arg(long = "node-selector", value_parser = parse_label, requires = "fleet")]
        node_selector: Vec<(String, String)>,
    },
    /// Delete the stack's VMs, last-started first (`--keep` only stops them).
    Down {
        #[arg(short = 'f', long, default_value = "fluxvm.toml")]
        file: PathBuf,
        /// Stack name, instead of reading it from the file.
        #[arg(long)]
        stack: Option<String>,
        #[arg(long)]
        keep: bool,
        #[command(flatten)]
        fleet: StackFleet,
    },
    /// List the stack's VMs with status and address.
    Ps {
        #[arg(short = 'f', long, default_value = "fluxvm.toml")]
        file: PathBuf,
        #[arg(long)]
        stack: Option<String>,
        #[command(flatten)]
        fleet: StackFleet,
    },
    /// Convert a docker-compose.yml into a stack file of container services (printed, or written with -o). What
    /// cannot be carried over (bind mounts, UDP, build, …) is listed on stderr.
    ImportCompose {
        #[arg(default_value = "docker-compose.yml")]
        file: PathBuf,
        /// Stack name; default: the compose file's `name`, else its directory's name.
        #[arg(long)]
        name: Option<String>,
        /// Write here instead of stdout (an existing file is not overwritten).
        #[arg(long = "out")]
        output: Option<PathBuf>,
    },
    /// Internal: relay stdin/stdout to a guest's vsock port through a runner's proxy socket. Used as ssh's ProxyCommand for
    /// guests with no network card.
    #[command(hide = true)]
    VsockProxy {
        socket: PathBuf,
        #[arg(default_value_t = 22)]
        port: u32,
    },
    /// A real Docker engine in a FluxVM VM, with its socket on this Mac: `docker build`, Compose, bind mounts and
    /// networks work. Start it with `fluxctl docker up`, then use `fluxctl docker run`, `compose`, or any installed Docker CLI plugin.
    Docker {
        #[command(subcommand)]
        command: DockerCommand,
    },
    /// A Kubernetes (k3s) cluster in FluxVM VMs (a server and optional workers, Cilium by default), with its API server and kubeconfig
    /// on this Mac. See
    /// `fluxctl kube up --help`.
    Kube {
        #[command(subcommand)]
        command: KubeCommand,
    },
    /// Boot a throwaway VM, SSH into it, and delete it when the session ends (`--keep` to retain it).
    /// `fluxctl run` on a Mac uses the built-in `debian-13`; elsewhere pass an image. On Linux the SSH session goes
    /// through a forward from a free port on 127.0.0.1 (22000-22999) that `run` adds itself.
    /// Everything after `--` runs in the guest instead of a shell.
    Run {
        /// Image name or path (default on macOS: debian-13; also debian-12, ubuntu-24.04, ubuntu-26.04,
        /// fedora-44, centos-stream-10, almalinux-10, rocky-10, kali).
        image: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value_t = 2)]
        cpus: u8,
        #[arg(long, default_value_t = 2048)]
        memory_mib: u64,
        /// Forward 127.0.0.1:HOST to guest port GUEST (TCP). Repeatable. Name ADDR to listen elsewhere, for example
        /// `0.0.0.0:8080:80` to let other machines in (Linux hosts; a Mac always listens on 127.0.0.1).
        #[arg(short = 'p', long = "publish", value_name = "[ADDR:]HOST:GUEST")]
        ports: Vec<String>,
        /// Share a host directory into the guest: HOST:GUEST[:ro]. Repeatable.
        #[arg(short = 'v', long = "volume", value_name = "HOST:GUEST[:ro]")]
        volumes: Vec<String>,
        /// Guest login user (default: your local user name).
        #[arg(long, short = 'l')]
        user: Option<String>,
        /// Keep the VM after the session instead of deleting it.
        #[arg(long)]
        keep: bool,
        /// Cold-boot a fresh VM every time instead of restoring the warm snapshot (macOS).
        #[arg(long)]
        no_warm: bool,
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// SSH into the guest at its `guest_ip` via the host OpenSSH client.
    /// Needs a reachable address and `sshd` in the guest — distinct from
    /// `console`/`login` (vsock agent PTY). Offers your own keys and, for a vz guest that authorises it, the daemon's
    /// key that `exec` uses.
    Ssh {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Login user (default: the user the VM's cloud-init created, else root).
        #[arg(long, short = 'l')]
        user: Option<String>,
        #[arg(long, short = 'p', default_value_t = 22)]
        port: u16,
        /// Start in the current folder, at the path it has in the guest. The folder must be inside one of the VM's shared
        /// folders. Put this before any command; what follows is then the command only, not ssh options.
        #[arg(long)]
        cwd: bool,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        ssh_args: Vec<String>,
    },
    /// Forward 127.0.0.1:HOST on this machine to a port of a running VM, over SSH. The forward runs in the background
    /// until `--stop`, or until its connection ends (the VM stops, this machine reboots); `--list` shows them. TCP only,
    /// and the guest side is the guest's own 127.0.0.1. Logs in with the same keys as `ssh`.
    /// Example: `fluxctl port-forward web 8080:80 5432`.
    PortForward(port_forward::PortForwardArgs),
    /// Show one VM's record (machinectl `status`/`show`). Same JSON as `get`.
    Show {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Guest power-off, asked of the guest itself: through the vsock guest agent, or on a vz Linux guest without
    /// `agent.enabled` over SSH (as root or with password-less sudo). Distinct from `stop`, which tears the VMM down
    /// from the host.
    Poweroff {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Guest reboot: through the vsock guest agent, or on a vz Linux guest without `agent.enabled` over SSH.
    Reboot {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Force-kill the VMM without guest ACPI powerdown (machinectl `kill`).
    /// Prefer `stop` for a clean shutdown.
    Kill {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Bind a host directory into the guest as virtiofs (machinectl `bind`).
    /// Same as `hotplug share`.
    Bind {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Absolute host directory to share.
        host_path: PathBuf,
        #[arg(long, default_value_t = false)]
        read_only: bool,
    },
    /// Start this VM automatically when `fluxctl serve` boots (machinectl
    /// `enable`). Marker under `state_dir/autostart/{id}`.
    Enable {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Clear the autostart mark (machinectl `disable`).
    Disable {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Tail the VM's captured console log file. REST equivalent:
    /// `GET /v1/vms/{id}/logs?lines=&follow=`.
    Logs {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// How many trailing lines to print (default 100).
        #[arg(long, default_value_t = 100)]
        lines: usize,
        /// Keep following new lines (like `tail -f`).
        #[arg(long, default_value_t = false)]
        follow: bool,
    },
    /// Run a command inside the guest over the vsock guest agent; a vz Linux guest without one is reached over SSH
    /// instead (other backends need `agent.enabled` in the VM spec). Prints the result as JSON and
    /// exits with the guest command's status: 124 if it timed out, 128+signal if a signal killed it, 1 if it was not run.
    Exec {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        /// JSON confinement policy (fluxvm-procbox policy shape) applied
        /// inside the guest with Landlock + seccomp; the response reports
        /// what was enforced.
        #[arg(long)]
        policy: Option<PathBuf>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Health-check the vsock guest agent (requires agent.enabled and an image that carries the agent; no SSH fallback) without
    /// spending a real `exec` round trip just to find out it's reachable —
    /// distinct from `qga ping`, which checks the QEMU guest-agent channel.
    Ping {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Copy a local file into the guest: over the vsock guest agent, or over SSH on a vz Linux guest without one
    /// (other backends need `agent.enabled`). REST: `/agent/put-file`.
    CopyTo {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Path to the file on this host.
        local: PathBuf,
        /// Destination path inside the guest; parent directories are
        /// created as needed.
        remote: String,
        /// Unix permission bits to set on the guest-side file, octal, e.g. `600`.
        /// Defaults to `644` if unset.
        #[arg(long, value_parser = agent_session::parse_octal)]
        mode: Option<u32>,
    },
    /// Copy a file out of the guest: over the vsock guest agent, or over SSH on a vz Linux guest without one (other
    /// backends need `agent.enabled`). REST: `/agent/get-file`. The guest file's own Unix permission bits are restored on
    /// the copy this host writes.
    CopyFrom {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Path to the file inside the guest.
        remote: String,
        /// Path to write on this host.
        local: PathBuf,
    },
    /// QEMU guest-agent (virtio-serial) helpers — Zyvor/GuestKit Windows agent.
    Qga {
        #[command(subcommand)]
        command: QgaCommand,
    },
    BuildImage {
        #[arg(long)]
        spec: PathBuf,
    },
    /// Import a VMware/other VM (OVA, OVF, VMDK, VHD(X), qcow2) as raw disks
    /// under state_dir/images/imported/NAME, repairing the boot disk for
    /// virtio. REST: `POST /v1/images/import`.
    ImportImage {
        /// Host path of the .ova/.ovf/disk (on the server with --server).
        source: PathBuf,
        #[arg(long)]
        name: String,
        /// Skip the offline guest repair.
        #[arg(long)]
        no_repair: bool,
        /// Uninstall open-vm-tools/vmware-tools packages, not only disable them.
        #[arg(long)]
        remove_vmware_tools: bool,
    },
    /// Manage the named/checksummed/optionally-signed image catalog (see
    /// config.catalog). Referencing a catalog name in a VM spec's `image`
    /// field (instead of a raw path) is handled automatically by `create` —
    /// these subcommands are only for building/signing/administering the
    /// catalog itself, and work offline against `catalog.path` with no
    /// `fluxctl serve` required.
    Catalog {
        #[command(subcommand)]
        command: CatalogCommand,
    },
    /// OCI images for `vz` sandboxes (macOS): each image's rootfs is built once per manifest digest and cached
    /// under `<state_dir>/oci`. See docs/oci-sandboxes.md.
    Oci {
        #[command(subcommand)]
        command: OciCommand,
    },
    /// VM images as OCI artifacts: push a raw disk or a prepared macOS template directory to any OCI registry and
    /// pull it onto another host. Chunked, zstd-compressed, zero chunks skipped, unchanged chunks never re-uploaded.
    /// Credentials: `FLUXVM_REGISTRY_USER` / `FLUXVM_REGISTRY_PASSWORD`. See docs/vm-images.md.
    VmImage {
        #[command(subcommand)]
        command: VmImageCommand,
    },
    /// Docker-style workflow for macOS guests: a local image store plus pull, push, tag, rmi, import. Each image is a
    /// macOS VM template; at most 2 macOS VMs run at once. See docs/macos-containers-design.md.
    Mac {
        #[command(subcommand)]
        command: mac_cmd::MacCommand,
    },
    /// Single-file VM disks as OCI artifacts (like KubeVirt containerDisk): push a raw or qcow2 image to any OCI
    /// registry and pull it back with every digest verified. Credentials: `FLUXVM_REGISTRY_USER` /
    /// `FLUXVM_REGISTRY_PASSWORD`. See docs/oci-disk-images.md.
    Image {
        #[command(subcommand)]
        command: ImageCommand,
    },
    /// Scan an OCI image (a layout directory, or one already in the local FluxVM store) for known
    /// vulnerabilities against a local advisory file. See docs/SCAN.md.
    Scan(scan_cmd::ScanArgs),
    /// Private VM-to-VM networks between `vz` guests (`apple.networks`, `oci.networks`). See docs/macos.md.
    Vznet {
        #[command(subcommand)]
        command: VznetCommand,
    },
    /// Virtualization.framework device state of a running `vz` VM, and the Mac's own capabilities. REST: `/v1/host/apple`
    /// and `/v1/vms/{id}/vz/*`. See docs/macos.md.
    Vz {
        #[command(subcommand)]
        command: VzCommand,
    },
    /// What each VM used (CPU, memory GiB-hours, disk, network) and, when you set rates with `fluxctl config set
    /// usage.cpu_hour 0.04`, what it cost. `--by vm|day|label:KEY`, `--since 7d`, `--label env=dev`. REST: `GET /v1/usage`.
    /// Counted automatically while VMs run; also in Studio's Usage page.
    Usage(usage_cmd::UsageArgs),
    /// Protect VMs from deletion (`limactl protect`): the daemon refuses to delete a VM labelled `fluxvm.io/protected=true`
    /// (HTTP 409) until `fluxctl unprotect`. `protect --list` shows them; `-l env=prod` protects by label. `prune` skips them.
    Protect(protect_cmd::ProtectArgs),
    /// Remove the deletion protection set by `fluxctl protect`.
    Unprotect(protect_cmd::UnprotectArgs),
    /// Where the disk space goes and how much `prune` could free, like `docker system df` (TYPE, TOTAL, ACTIVE, SIZE,
    /// RECLAIMABLE). `-v` lists every VM and branch. REST: `GET /v1/host/storage`.
    Df(df_cmd::DfArgs),
    /// Delete stopped VMs in one step. Previews by default; `--yes` deletes. `--older-than 7d`, `-l SELECTOR`,
    /// `--failed`. Never touches running or protected VMs.
    Prune(prune_cmd::PruneArgs),
    /// Live per-VM CPU, memory, disk and network (like `orb top`). `--once`, `--sort cpu|mem|disk|net|name`, `--all`,
    /// `--json`. REST: `GET /v1/stats` (two samples give the rates).
    Top(top_cmd::TopArgs),
    /// Guest-network observability: flows, DNS, roll-ups, packet capture. REST: `/v1/netobs/*`. Always talks to the
    /// daemon (`--server`, the current context, or the local `listen`). See docs/netobs.md.
    Netobs {
        #[command(subcommand)]
        command: netobs::NetobsCommand,
    },
    /// AI-agent sessions: a sandbox with a workspace, a network policy, checkpoints and a ledger.
    /// REST: `/v1/agents/sessions/*`. Always talks to the daemon (`--server`, the current context, or the
    /// local `listen`). See docs/agent-sessions.md.
    Agent {
        #[command(subcommand)]
        command: agent_session::AgentCommand,
    },
    /// List image catalog entries (machinectl `list-images`).
    ListImages,
    /// Show one catalog entry (machinectl `image-status` / `show-image`).
    #[command(visible_alias = "show-image")]
    ImageStatus { name: String },
    /// Clone a catalog entry (machinectl `clone`).
    Clone { name: String, new_name: String },
    /// Rename a catalog entry (machinectl `rename`).
    Rename { name: String, new_name: String },
    /// Mark a catalog entry read-only (machinectl `read-only`). Use `--off`
    /// to unlock.
    ReadOnly {
        name: String,
        #[arg(long, default_value_t = false)]
        off: bool,
    },
    /// Remove a catalog entry (machinectl `remove`). For VMs use `terminate`.
    Remove { name: String },
    /// Remove orphaned catalog download cache (machinectl `clean`).
    Clean,
    /// Fetch a remote image into the catalog (machinectl `pull-raw`).
    PullRaw {
        name: String,
        #[arg(long)]
        source: String,
        #[arg(long, default_value = "qcow2")]
        format: String,
    },
    /// Register a local image file in the catalog (machinectl `import-raw`).
    ImportRaw {
        name: String,
        #[arg(long)]
        source: String,
        #[arg(long, default_value = "qcow2")]
        format: String,
    },
    /// Export a catalog entry's file (machinectl `export-raw`).
    ExportRaw { name: String, dest: PathBuf },
    /// Not supported — FluxVM images are raw/qcow2, not tar. Use `pull-raw`.
    PullTar {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _args: Vec<String>,
    },
    /// Not supported — use `import-raw` for a local disk image.
    ImportTar {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _args: Vec<String>,
    },
    /// Not supported — use `import-raw` for a local disk image.
    ImportFs {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _args: Vec<String>,
    },
    /// Not supported — use `export-raw`.
    ExportTar {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _args: Vec<String>,
    },
    /// Image transfers are synchronous in FluxVM; always empty (machinectl
    /// `list-transfers`).
    ListTransfers,
    #[command(name = "cancel")]
    CancelTransfer {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _args: Vec<String>,
    },
    /// Edit is not applicable — change resources with `set-limit`/`resources`,
    /// or recreate from an updated spec.
    Edit {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, hide = true)]
        _args: Vec<String>,
    },
    /// Manage warm VM pools — pre-booted, paused VMs handed out on claim in
    /// roughly resume time instead of full create time.
    Pool {
        #[command(subcommand)]
        command: PoolCommand,
    },
    /// Offline policy simulator: would this connection be allowed and which rule decides? `--against NEW` lists the
    /// connections a policy change would flip. Reads JSON files, needs no daemon or privileges; exits 1 when a policy
    /// has an error (a malformed CIDR or port rule).
    WhatIf(whatif::WhatIfArgs),
    /// Offline checks of a per-exec confinement policy (`exec-policy check`): will the command start, and what would a
    /// guest with a given Landlock ABI enforce or refuse?
    ExecPolicy {
        #[command(subcommand)]
        command: exec_policy_check::ExecPolicyCommand,
    },
    /// Explain an API error code (`NOT_FOUND`, `429`, `required`): what it means, what usually causes it and what to do.
    /// Offline; `--list` shows them all.
    Explain(explain::ExplainArgs),
    /// Repair what is safe to repair by itself (start a stopped service, create a missing folder, pull a missing
    /// image) and print the exact commands for the rest. Never runs sudo without `--sudo`, never changes a security
    /// setting, and records what it changed.
    Fix(cluster_cmd::FixArgs),
    /// Quick end-to-end smoke check of this install: the daemon answers, the Docker socket answers /_ping and a version call,
    /// the VM backend is available, the cache folder is writable, there is disk space, the scheduler API lists VMs and the
    /// macOS LaunchAgent is loaded. Prints PASS/WARN/FAIL for each with a plain-English "what to do"; exit code 1 when anything
    /// fails. `--fix` applies the safe repairs of `fluxctl fix` and checks again. Studio: Home, Self-test.
    SelfTest(self_test_cmd::SelfTestArgs),
    /// Every FluxVM LaunchAgent on this Mac in one list with a plain-English health (`list`, the default), `restart NAME` and
    /// `repair` (loads the ones that are installed but not loaded). Studio: Home, Background services.
    Agents {
        #[command(subcommand)]
        command: Option<agents_cmd::AgentsCommand>,
    },
    /// Collect what a maintainer needs (versions, cluster health, recent logs, instances, config, disk/RAM/network) into one
    /// .tar.gz with every secret removed, and print its path. Works with the daemon down; says what it skipped and why.
    /// Studio: Home, Download support bundle.
    SupportBundle(support_cmd::SupportBundleArgs),
    /// Share a stopped macOS instance as one file: writes a self-contained bundle (disk and checksum, no secrets or logins) and
    /// prints the one `fluxctl import` line that restores it on another Mac. `--serve` also offers it once over local HTTP.
    /// Nothing is uploaded and nothing is sent to us. Studio: Mac, Share.
    Share(share_cmd::ShareArgs),
    /// Restore a shared bundle (a file, or the link `fluxctl share --serve` printed) as a macOS image: `fluxctl import FILE --as NAME:TAG`.
    Import(share_cmd::ImportArgs),
    /// Offline checks of a VM spec (`vm-spec check`): unknown keys, values the daemon refuses, settings the chosen
    /// backend ignores, missing paths.
    VmSpec {
        #[command(subcommand)]
        command: vm_spec::VmSpecCommand,
    },
    /// Offline check of whether a VM can move between two hosts (`host-compat check SRC DST [--spec VM]`): CPU vendor
    /// and flags, hypervisor versions, passthrough devices, huge pages, NUMA nodes.
    HostCompat {
        #[command(subcommand)]
        command: host_plan::HostCompatCommand,
    },
    /// Offline placement advice for one VM on a saved host graph (`place advise --host H --spec S`): NUMA node,
    /// whole-core cpuset, huge pages, IOMMU groups.
    Place {
        #[command(subcommand)]
        command: host_plan::PlaceCommand,
    },
    /// Validate boot-time and density benchmark reports and compare two of them (`bench-report check|compare`).
    BenchReport {
        #[command(subcommand)]
        command: host_plan::BenchReportCommand,
    },
    /// Per-VM network policy and dataplane introspection
    /// (`/v1/vms/{id}/network/*`). Distinct from `group`/`cnp`/`dataplane`,
    /// which are host-wide.
    Network {
        #[command(subcommand)]
        command: NetworkCommand,
    },
    /// Security groups for the VM-edge dataplane.
    Group {
        #[command(subcommand)]
        command: GroupCommand,
    },
    /// CNP documents compiled onto FluxVM security groups.
    Cnp {
        #[command(subcommand)]
        command: CnpCommand,
    },
    /// Reserved + group numeric identities.
    Identity {
        #[command(subcommand)]
        command: IdentityCommand,
    },
    /// Production dataplane health, ipcache, and FQDN refresh.
    Dataplane {
        #[command(subcommand)]
        command: DataplaneCommand,
    },
    /// Correlate Runtime Intelligence with VM-edge policy and flow state.
    /// Works as a direct one-shot and does not require the intelligence HTTP daemon.
    Diagnose {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Live VM Flight Recorder events from KVM/scheduler/block/vhost eBPF probes.
    Trace {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long, default_value_t = 5)]
        seconds: u64,
        #[arg(long, default_value_t = 128)]
        limit: usize,
        /// json | jsonl
        #[arg(long, default_value = "json")]
        output: String,
    },
    /// Snapshot of identities, groups, CNPs, and labeled VMs.
    Observe,
    /// Find a machine, image, kube app or volume by name, label (`env=dev`), image reference or port, and print the command
    /// that opens each hit. The same search as Studio's Cmd/Ctrl-K. Example: `fluxctl find web`, `fluxctl find :8080 --json`.
    Find(find_cmd::FindArgs),
    /// The audit log: what was changed, by whom, when, and whether it worked. `ls` to look, `export` to keep a copy.
    /// REST: `GET /v1/audit`.
    Audit {
        #[command(subcommand)]
        command: audit_cmd::AuditCommand,
    },
    /// One chronological feed of what happened: VM lifecycle, Mac instances, Kubernetes, containers, backup and schedule
    /// runs, and the audit log, merged. `--follow` keeps watching. REST: `GET /v1/events` (add `?source=`),
    /// `GET /v1/events/stream` (SSE).
    Events(events_cmd::EventsArgs),
    /// What needs attention now: warnings and errors of the last day, failed backups and schedule runs, unhealthy Mac
    /// instances and cluster health problems, each with the next step. Exit code 1 when any is an error. `snooze KEY`
    /// hides one for 24 hours. REST: `GET /v1/alerts`, `POST /v1/alerts/snooze`.
    Alerts(alerts_cmd::AlertsArgs),
    /// Per-token quota limits and usage. With `--token` (or `FLUXVM_TOKEN`)
    /// asks the running daemon (`GET /v1/quotas/me`); otherwise computes
    /// locally for `--name` (a configured token name).
    Quota {
        #[arg(long, env = "FLUXVM_TOKEN", hide_env_values = true)]
        token: Option<String>,
        #[arg(long)]
        name: Option<String>,
    },
    /// Print a shell completion script: `fluxctl completions zsh > _fluxctl`.
    Completions { shell: clap_complete::Shell },
    /// Shell completion: `completion bash|zsh|fish` prints the script, `completion install` puts it where your shell
    /// looks (it names the one file it writes). Offered once on the first interactive run.
    Completion {
        #[command(subcommand)]
        command: completion_cmd::CompletionCommand,
    },
    /// The guest kernel Firecracker and agent sandboxes boot: `kernel fetch` downloads the pinned one and checks its
    /// SHA-256. Runs only when you run it.
    Kernel {
        #[command(subcommand)]
        command: kernel_cmd::KernelCommand,
    },
    /// Replace this binary with the latest release, after checking its SHA-256 (refuses without one). Never runs by itself
    /// and asks first; `--check` only looks. Releases come from `cli.upgrade_url` (see `fluxctl config`).
    Upgrade(upgrade_cmd::UpgradeArgs),
    /// One-command stacks built into fluxctl (Postgres and Adminer, Redis, Mailpit, nginx, whoami): `templates ls`, then
    /// `templates run NAME`. Also in Studio's Templates page.
    Templates {
        #[command(subcommand)]
        command: templates_cmd::TemplatesCommand,
    },
    /// The commands you will want, grouped. Also in Studio's Cheatsheet page.
    Cheatsheet {
        #[arg(long)]
        json: bool,
    },
    /// Model Context Protocol server for AI agents (Hermes Agent, ...).
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// Guest operations over the QEMU guest agent; reached as `vm guest …`.
    #[command(hide = true)]
    Guest {
        #[command(subcommand)]
        command: guest_cmd::GuestCommand,
    },
    /// Host Metal/MLX (or llama.cpp) inference for `apple.host_gpu` sandboxes.
    Infer {
        #[command(subcommand)]
        command: infer::InferCommand,
    },
    /// Hubble-lite flows and CiliumEndpoint views.
    Hubble {
        #[command(subcommand)]
        command: HubbleCommand,
    },
    /// Live VM migration -- source-side VMM transport only (QEMU and Cloud
    /// Hypervisor; see docs/runtime-boundary.md's runtime contract v1), plus
    /// the target-side `receiver` arm that prepares a QEMU migrate-incoming
    /// listener. Fabric owns host selection, storage, and target-arming; this
    /// is the standalone-mode escape hatch for triggering the same
    /// `/v1/vms/{id}/migration/*` and `/v1/migration/receivers` REST
    /// primitives without Fabric or a raw HTTP call.
    Migrate {
        #[command(subcommand)]
        command: MigrateCommand,
    },
    /// Agent-sandbox track: create/list/snapshot sandboxes and reach their
    /// guest filesystem / process APIs. REST equivalents under `/v1/sandboxes*`.
    Sandbox {
        #[command(subcommand)]
        command: SandboxCommand,
    },
    /// Manage a multi-host fleet through its central registry
    /// (`fluxvm-agent central`) — see docs/operations.md's "Distributed
    /// node-agent" section. Previously every one of these operations meant
    /// a raw `curl` call against `/fleet/*`; this closes the same
    /// no-CLI-equivalent gap `migrate`/`ping`/`copy-to` already closed for
    /// the per-node REST API, for the fleet-wide one.
    Fleet {
        /// Base URL of the `fluxvm-agent central` instance, e.g.
        /// `http://fleet-registry:7799`.
        #[arg(long, env = "CENTRAL_URL", default_value = "http://127.0.0.1:7799")]
        central: String,
        /// Bearer token matching `fluxvm-agent central --token`. Omit if
        /// the registry has no token configured.
        #[arg(long, env = "FLUXVM_AGENT_TOKEN", hide_env_values = true)]
        token: Option<String>,
        #[command(subcommand)]
        command: FleetCommand,
    },
}

/// One VM by id/name/prefix, or every VM matching a label selector.
#[derive(clap::Args, Debug, Clone)]
#[group(skip)]
struct Target {
    #[arg(value_parser = output::parse_vm_ref, required_unless_present = "selector", conflicts_with = "selector")]
    id: Option<Uuid>,
    /// Label selector, e.g. `env=dev,team!=core,gpu`.
    #[arg(short = 'l', long = "selector")]
    selector: Option<String>,
    /// Confirm a destructive bulk (`-l`) operation.
    #[arg(long, default_value_t = false)]
    yes: bool,
}

#[derive(Subcommand)]
enum FleetCommand {
    /// What you have and what needs attention: a tenant's quota, Macs and next step, or the operator's fleet
    /// health. Start here.
    Status,
    /// Launch a VM from the image catalog (or a disk path on the Mac). Picks a name, the image's default size and
    /// a Mac with room; `--mac` pins one. Example: `fluxctl fleet launch --image macos-27-xcode --ttl 8h`.
    Launch {
        /// VM name (default: the image name plus a number).
        name: Option<String>,
        /// Catalog image (`fluxctl fleet images`).
        #[arg(long, required_unless_present = "disk")]
        image: Option<String>,
        /// A disk path on the Mac instead of a catalog image.
        #[arg(long, conflicts_with = "image")]
        disk: Option<String>,
        /// Guest OS for `--disk`.
        #[arg(long, value_parser = ["macos", "linux"])]
        guest: Option<String>,
        #[arg(long)]
        vcpus: Option<u8>,
        #[arg(long)]
        memory_gib: Option<u64>,
        /// The Mac to run on.
        #[arg(long)]
        mac: Option<String>,
        /// Join a private network across Macs (`fluxctl fleet networks`). Repeatable.
        #[arg(long)]
        network: Vec<String>,
        /// Delete the VM automatically after this long (`30m`, `8h`, `7d`).
        #[arg(long, value_parser = fleet_cli::parse_duration)]
        ttl: Option<u64>,
        /// Attach a persistent volume (`fluxctl fleet volumes`), by name or id. Repeatable. The VM runs on the
        /// volumes' Mac; Linux guests only.
        #[arg(long)]
        volume: Vec<String>,
    },
    /// Run a command in a VM, found by name or ID prefix. Output and exit code are the guest's.
    /// Example: `fluxctl fleet run ios-build-1 -- xcodebuild -version`.
    Run {
        vm: String,
        #[arg(long)]
        timeout: Option<u64>,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// Start a stopped VM (by name or ID prefix).
    Start { vm: String },
    /// Shut a VM down; its disk is kept (asks first on a terminal).
    Stop {
        vm: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Restart a VM (asks first on a terminal).
    Restart {
        vm: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Pause a running VM (its memory is kept; it does not run).
    Pause { vm: String },
    /// Resume a paused VM.
    Resume { vm: String },
    /// The end of a VM's console log.
    Logs {
        vm: String,
        #[arg(long, default_value_t = 100)]
        lines: usize,
    },
    /// Delete a VM, found by name or ID prefix. Asks first on a terminal.
    Rm {
        vm: String,
        /// Do not ask.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Save a picture of a VM's display (found by name or ID prefix). Example: `fluxctl fleet screen ios-build-1`.
    Screen {
        vm: String,
        /// Where to write it (default: `<vm>.png`, or `.svg` from a simulated Mac).
        #[arg(long, short = 'f')]
        file: Option<PathBuf>,
        /// Largest width in pixels.
        #[arg(long, default_value_t = 1920)]
        max_width: u32,
    },
    /// The activity log: every change made through central, newest first. A tenant sees its own.
    Events {
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Operator only: one tenant's actions.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// A tenant's named API keys: list (default), create, revoke. Keys are made and revoked with the tenant's primary
    /// token (or by the operator with `--tenant`).
    Keys {
        /// Operator only: whose keys.
        #[arg(long, global = true)]
        tenant: Option<String>,
        #[command(subcommand)]
        command: Option<FleetKeyCommand>,
    },
    /// The price list. `--set FILE` (operator) replaces it with a JSON file shaped like `fleet prices -o json`.
    Prices {
        #[arg(long)]
        set: Option<PathBuf>,
    },
    /// A month's statement: what leases and VMs cost. A tenant sees its own; the operator every tenant's.
    Bill {
        /// `2026-10` (default: this month).
        #[arg(long)]
        month: Option<String>,
        /// Operator only: one tenant.
        #[arg(long)]
        tenant: Option<String>,
        #[arg(long)]
        csv: bool,
    },
    /// Show or set a tenant's monthly budget (a warning at 80% and when over; nothing is stopped).
    Budget {
        /// The monthly amount; `0` removes it. Omit to show the current budget and spend.
        amount: Option<f64>,
        /// Operator only: whose budget.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Recent notifications: leases ending, budgets, VM changes (and, for the operator, Macs down, drains, scrubs).
    Notifications {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Webhooks that receive notifications as signed JSON: list (default), add, rm, test.
    Webhooks {
        #[command(subcommand)]
        command: Option<FleetWebhookCommand>,
    },
    /// The image catalog: list (default), add or remove (operator).
    Images {
        #[command(subcommand)]
        command: Option<FleetImageCommand>,
    },
    /// Private networks across Macs: list (default), show, create, delete, rotate, add-mac, remove-mac.
    Networks {
        #[command(subcommand)]
        command: Option<FleetNetworkCommand>,
    },
    /// List every registered node, each with its live `healthy`/`cordoned`
    /// state and free capacity. REST equivalent: `GET /fleet/nodes`.
    Nodes {
        /// Only nodes that match `KEY=VALUE`: name, state (healthy, unhealthy, cordoned) or label (`label=zone=lab`). Repeatable; all
        /// must match.
        #[arg(short = 'f', long = "filter", value_name = "KEY=VALUE")]
        filter: Vec<String>,
    },
    /// Exactly one node's own record -- the same shape a `Nodes` list entry
    /// has, without fetching and filtering the whole fleet just to check one
    /// node's `healthy`/`cordoned`/free-capacity state. REST equivalent:
    /// `GET /fleet/nodes/{name}`.
    Node { name: String },
    /// Exclude a node from automatic (residual-capacity) placement without
    /// touching any VM already on it or deregistering the node — same
    /// semantics as `kubectl cordon`. REST equivalent:
    /// `POST /fleet/nodes/{name}/cordon`.
    Cordon { name: String },
    /// Clear a node's cordon, re-admitting it to automatic placement. REST
    /// equivalent: `POST /fleet/nodes/{name}/uncordon`.
    Uncordon { name: String },
    /// Permanently forget a decommissioned node's registry entry. Only
    /// works once the node's heartbeat has already gone stale — the
    /// registry rejects deregistering a still-healthy node (409), since its
    /// very next heartbeat would just re-add it. REST equivalent:
    /// `DELETE /fleet/nodes/{name}`.
    Deregister { name: String },
    /// Fleet-wide capacity summary computed from each node's last
    /// heartbeat — no proxy calls to any node's own `fluxctl serve`. REST
    /// equivalent: `GET /fleet/capacity`.
    Capacity,
    /// Create a VM through the fleet: residual-capacity placement picks a
    /// healthy, uncordoned node unless `--node` names one explicitly (which
    /// bypasses placement entirely, same as `kubectl` with `spec.nodeName`
    /// set — including landing on a cordoned node and ignoring any
    /// `--node-selector`). REST equivalent: `POST /fleet/vms`.
    Create {
        /// Path to a `CreateVmRequest` JSON spec, same shape `fluxvm
        /// create --spec` takes.
        #[arg(long)]
        spec: PathBuf,
        /// Exact node name to create on, bypassing automatic placement.
        #[arg(long)]
        node: Option<String>,
        /// Restrict automatic placement to a node whose labels (set via
        /// `fluxvm-agent node --label key=value`) match, as `key=value`.
        /// Repeatable. Ignored when `--node` is also given. Merged with
        /// (and overriding) any `"nodeSelector"` already in the spec file,
        /// the same override relationship `--node` has with the spec's own
        /// `"node"` field.
        #[arg(long = "node-selector", value_parser = parse_label)]
        node_selector: Vec<(String, String)>,
    },
    /// The fleet-wide VM list, each entry tagged with which node it's on.
    /// Any node this couldn't account for (unreachable, stale, or erroring)
    /// is named in the response's `unreachable_nodes` field rather than
    /// silently missing from `items`. REST equivalent: `GET /fleet/vms`.
    Vms,
    /// The VMs on exactly one node, queried directly against that node
    /// rather than filtered out of the fleet-wide list — works even when
    /// other nodes in the fleet are unreachable. REST equivalent:
    /// `GET /fleet/nodes/{name}/vms`.
    NodeVms { name: String },
    /// Delete a VM on a specific node through the fleet proxy. REST
    /// equivalent: `DELETE /fleet/vms/{node}/{id}`.
    Delete { node: String, id: Uuid },
    /// Tenants (operator): create, list, quota, disable, rotate token. See docs/mac-cloud-tenancy.md.
    Tenant {
        #[command(subcommand)]
        command: FleetTenantCommand,
    },
    /// Mac host leases: a tenant rents a whole, empty Mac for at least 24 hours.
    Lease {
        #[command(subcommand)]
        command: FleetLeaseCommand,
    },
    /// Cordon a node and handle its VMs: `cordon` (default) only reports, `evict-ephemeral` deletes VMs with a TTL
    /// or `fluxvm.dev/ephemeral=true`, `reschedule` also recreates `"reschedulable": true` VMs on another node.
    /// REST: `POST /fleet/nodes/{name}/drain`.
    Drain {
        name: String,
        #[arg(long, default_value = "cordon")]
        mode: String,
        /// Drain a node that is leased to a tenant.
        #[arg(long)]
        force: bool,
    },
    /// Drain progress and lease/scrub state of a node. REST: `GET /fleet/nodes/{name}/drain`.
    DrainStatus { name: String },
    /// Clear a node released from a lease for reuse (refused while it runs VMs unless `--force` deletes them).
    /// REST: `POST /fleet/nodes/{name}/scrub`.
    Scrub {
        name: String,
        #[arg(long)]
        force: bool,
    },
    /// Metering per tenant (VM, vCPU and memory hours; actual and billable lease hours). REST: `GET /fleet/usage`.
    Usage {
        /// RFC 3339 start (default: 30 days before `--to`).
        #[arg(long)]
        from: Option<String>,
        /// RFC 3339 end (default: now).
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        tenant: Option<String>,
        /// CSV instead of JSON.
        #[arg(long)]
        csv: bool,
    },
    /// Reconcile the VM ledger against every node and end expired leases now. REST: `POST /fleet/reconcile`.
    Reconcile,
    /// Run a command in a VM through its node's guest agent, and exit with its status. REST:
    /// `POST /fleet/vms/{node}/{id}/exec`.
    Exec {
        node: String,
        id: String,
        #[arg(long)]
        timeout: Option<u64>,
        #[arg(trailing_var_arg = true, required = true)]
        command: Vec<String>,
    },
    /// The busiest VMs right now: CPU (share of each VM's vCPUs), memory, disk and network from central's last
    /// sample. Example: `fluxctl fleet top --sort mem -n 10`.
    Top {
        /// Order by `cpu` (default) or `mem`.
        #[arg(long, default_value = "cpu", value_parser = ["cpu", "mem"])]
        sort: String,
        /// Show only the first N VMs.
        #[arg(long, short = 'n')]
        limit: Option<usize>,
    },
    /// A VM's CPU, memory, disk and network over the last hour (or `--range 6h|24h`), found by name or ID prefix.
    /// Example: `fluxctl fleet metrics ios-build-1 --range 6h`.
    Metrics {
        vm: String,
        #[arg(long, default_value = "1h", value_parser = ["1h", "6h", "24h"])]
        range: String,
    },
    // ---- snapshots ----
    /// Snapshot a VM (by name or ID prefix): a copy-on-write clone of its disk, in any state. `--memory` also saves
    /// what is running (the VM must be running or paused), so a restore resumes it there.
    /// Example: `fluxctl fleet snapshot ios-build-1 --name before-upgrade`.
    Snapshot {
        vm: String,
        /// Snapshot name (default: `snap-<UTC time>`).
        #[arg(long)]
        name: Option<String>,
        /// Save the guest's memory and device state too.
        #[arg(long)]
        memory: bool,
    },
    /// A VM's snapshots, newest first, with their size and whether they hold memory.
    Snapshots { vm: String },
    /// Put a VM back to a snapshot: it is stopped, its disk swapped back from the snapshot, and started again. Asks
    /// first on a terminal.
    Restore {
        vm: String,
        snapshot: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Delete one of a VM's snapshots. Asks first on a terminal.
    SnapshotRm {
        vm: String,
        snapshot: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// A new VM on the same Mac, from one of a VM's snapshots or (without `--snapshot`) from the stopped VM itself.
    /// It counts against your quota. Example: `fluxctl fleet clone ios-build-1 ios-build-2 --snapshot before-upgrade`.
    #[command(name = "clone")]
    CloneVm {
        vm: String,
        new_name: String,
        #[arg(long)]
        snapshot: Option<String>,
    },
    // ---- volumes ----
    /// Persistent volumes: disks that keep their data when the VM using them is deleted. A tenant sees its own.
    Volumes {
        /// Operator only: one tenant's volumes.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Create a persistent volume on one Mac. Example: `fluxctl fleet volume-create pg-data --size 50`, then
    /// `fluxctl fleet launch --image debian-13 --volume pg-data`.
    VolumeCreate {
        name: String,
        /// Size in GiB (1-2048). The file is sparse: space is used on the Mac as the guest writes.
        #[arg(long)]
        size: u64,
        /// The Mac to put it on (default: one you lease, else the one with the most free memory).
        #[arg(long)]
        node: Option<String>,
        /// Operator only: the tenant that owns it.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Delete a volume and its data (refused while a VM uses it). Asks first on a terminal.
    VolumeRm {
        name: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Grow a detached volume to `--size` GiB. Grow the file system in the guest afterwards.
    VolumeResize {
        name: String,
        #[arg(long)]
        size: u64,
    },
    // ---- tunnel ----
    /// SSH into a VM through central, without reaching its Mac: runs your `ssh` with a ProxyCommand tunnel, so keys,
    /// agents and ssh_config work as usual. The user is `-l`, `user@vm`, the image's `ssh_user`, or `admin`.
    /// Example: `fluxctl fleet ssh web-1 -- -L 5432:localhost:5432`.
    Ssh {
        /// `[user@]vm`: a VM name, id or id prefix (or `node/id`).
        vm: String,
        /// Login name on the VM.
        #[arg(short = 'l', long)]
        user: Option<String>,
        /// Passed to ssh after the host: options, or a command to run.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Relay stdin/stdout through a tunnel to a port of a VM, for `ssh -o ProxyCommand="fluxctl fleet tunnel-stdio
    /// <vm> %p"`. REST: `GET /fleet/vms/{node}/{id}/tunnel?port=N` (WebSocket).
    TunnelStdio {
        /// VM name, id or id prefix, or `node/id`.
        vm: String,
        port: u16,
    },
    /// Forward a local port to a port of a VM through central; every connection gets its own tunnel. Example:
    /// `fluxctl fleet port-forward web-1 8080:80`.
    PortForward {
        vm: String,
        /// `local:remote`, or `remote` for the same port on both ends.
        ports: String,
        /// Local address to listen on.
        #[arg(long, default_value = "127.0.0.1")]
        address: String,
    },
    /// Open tunnels (a tenant sees its own) and closing them. REST: `GET /fleet/tunnels`, `DELETE /fleet/tunnels/{id}`.
    Tunnels {
        #[command(subcommand)]
        command: Option<fleet_cli::tunnel::TunnelsCommand>,
    },
    // ---- warmpool ----
    /// Warm pools: VMs booted ahead of time, so a launch of their image starts in seconds. Shows ready and booting
    /// VMs and the last day's claims. REST: `GET /fleet/pools`.
    Pools,
    /// Create a warm pool. Example: `fluxctl fleet pool-create ios-ci --image macos-27-xcode --min-ready 2`. A tenant's
    /// pool runs on the Macs it leases; the operator's is shared (Macs nobody leases) unless `--tenant` is given.
    PoolCreate {
        name: String,
        /// Catalog image (`fluxctl fleet images`).
        #[arg(long)]
        image: String,
        /// VMs kept booted and idle.
        #[arg(long, default_value_t = 1)]
        min_ready: u32,
        /// Most VMs from the pool alive at once, warm plus claimed (default: 4 x min-ready, at least min-ready + 4).
        #[arg(long)]
        max: Option<u32>,
        /// vCPUs per VM (default: the image's).
        #[arg(long)]
        vcpus: Option<u32>,
        /// Memory per VM: `16` or `16G` (GiB), `4096M` (default: the image's).
        #[arg(long, value_parser = fleet_cli::warmpool::parse_memory)]
        memory: Option<u64>,
        /// Operator only: the tenant that owns the pool.
        #[arg(long)]
        tenant: Option<String>,
        /// Only nodes with this label, as `key=value`. Repeatable.
        #[arg(long = "node-selector", value_parser = parse_label)]
        node_selector: Vec<(String, String)>,
        /// Only this node. Repeatable.
        #[arg(long = "node")]
        nodes: Vec<String>,
    },
    /// Change how many VMs a pool keeps ready (`0` pauses it) or its maximum. REST: `PATCH /fleet/pools/{name}`.
    PoolSet {
        name: String,
        #[arg(long)]
        min_ready: Option<u32>,
        #[arg(long)]
        max: Option<u32>,
    },
    /// Delete a pool and its warm VMs; VMs already claimed keep running. Asks first on a terminal.
    PoolRm {
        name: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    // ---- sso ----
    /// The people who sign in to the console with SSO, and their roles. A tenant sees its own team; the operator
    /// passes `--tenant`.
    Members {
        /// Operator only: whose members.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Invite a person by email: they can then sign in to the console with SSO. Roles: viewer (reads), member
    /// (VMs and networks), admin (also leases, keys, members, budget, webhooks), owner (everything).
    MemberAdd {
        email: String,
        #[arg(long, default_value = "member", value_parser = ["owner", "admin", "member", "viewer"])]
        role: String,
        /// Operator only: the tenant.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Remove a member; their console sessions end at once.
    MemberRm {
        email: String,
        /// Operator only: the tenant.
        #[arg(long)]
        tenant: Option<String>,
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
    /// Change a member's role (owner, admin, member or viewer).
    MemberRole {
        email: String,
        #[arg(value_parser = ["owner", "admin", "member", "viewer"])]
        role: String,
        /// Operator only: the tenant.
        #[arg(long)]
        tenant: Option<String>,
    },
    // ---- signup ----
    /// Create an account on a central with self-service sign-up on; needs no token and prints the account's token
    /// once. Example: `fluxctl fleet --central https://cloud.example.com signup acme --email you@acme.io`.
    Signup {
        /// Account ID: lowercase letters, digits and '-', used in URLs and network names.
        tenant_id: String,
        #[arg(long)]
        email: String,
        /// Name shown in the console (default: the ID).
        #[arg(long)]
        name: Option<String>,
    },
    /// Confirm a sign-up from the token in the mailed link (the link's page does the same) and print the account's
    /// token, once. Example: `fluxctl fleet --central https://cloud.example.com signup-verify fvv_...`.
    SignupVerify {
        /// The token from the confirmation link (or the whole link).
        token: String,
    },
    /// Invoices with their status and a link to pay. A tenant sees its own; the operator everyone's.
    Invoices {
        /// `2026-09` (default: every month).
        #[arg(long)]
        month: Option<String>,
        /// Operator only: one tenant.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// Operator: turn a finished month's statements into Stripe invoices, one per tenant with billing on. Safe to run
    /// again: a tenant already invoiced for the month is skipped.
    InvoiceRun {
        /// `2026-09`.
        #[arg(long)]
        month: String,
        /// Only this tenant.
        #[arg(long)]
        tenant: Option<String>,
        /// Do not ask.
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// A Stripe Checkout link to save a payment method for your invoices (tenant).
    PaymentMethod,
}

#[derive(Subcommand)]
enum FleetWebhookCommand {
    List,
    /// Add a webhook; prints its signing secret once.
    Add {
        url: String,
        /// Only these events (repeatable), e.g. `--event lease.ending --event budget.over`. Default: all.
        #[arg(long = "event")]
        events: Vec<String>,
    },
    Rm {
        id: String,
    },
    /// Send a test event and show what the endpoint answered.
    Test {
        id: String,
    },
}

#[derive(Subcommand)]
enum FleetKeyCommand {
    List,
    /// Create a key; prints its token once.
    Create {
        name: String,
        /// Days until it stops working (default 90; 0 never expires).
        #[arg(long, default_value_t = 90)]
        expires_days: i64,
        /// It can only read.
        #[arg(long)]
        read_only: bool,
    },
    /// Revoke a key by name or id; anything using it stops working at once.
    Revoke {
        key: String,
    },
}

#[derive(Subcommand)]
enum FleetImageCommand {
    List,
    /// Add or replace an image (operator). Put the disk on the Macs first (`fluxctl vm-image pull`).
    Add {
        name: String,
        /// The disk's path on every Mac that runs it.
        #[arg(long)]
        path: String,
        #[arg(long, value_parser = ["macos", "linux"])]
        guest: String,
        /// Default vCPUs.
        #[arg(long, default_value_t = 4)]
        vcpus: u8,
        /// Default memory.
        #[arg(long, default_value_t = 8)]
        memory_gib: u64,
        #[arg(long)]
        display_name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// Where it came from, e.g. an OCI reference (shown to tenants).
        #[arg(long)]
        source: Option<String>,
    },
    /// Remove an image from the catalog (VMs made from it keep running).
    Remove {
        name: String,
    },
}

#[derive(Subcommand)]
enum FleetNetworkCommand {
    List,
    Show {
        name: String,
    },
    /// Create a network; members default to every Mac the tenant leases.
    Create {
        name: String,
        /// A member Mac. Repeatable.
        #[arg(long)]
        mac: Vec<String>,
        /// Operator only: the tenant that owns it.
        #[arg(long)]
        tenant: Option<String>,
        /// Guest addresses each Mac gets.
        #[arg(long, default_value_t = 30)]
        vms_per_mac: u8,
        #[arg(long, default_value_t = 1400)]
        mtu: u32,
    },
    Delete {
        name: String,
        #[arg(long, short = 'y')]
        yes: bool,
    },
    /// Issue a new key; Macs switch over without dropping traffic.
    Rotate {
        name: String,
    },
    AddMac {
        name: String,
        mac: String,
    },
    RemoveMac {
        name: String,
        mac: String,
    },
}

#[derive(Subcommand)]
enum FleetTenantCommand {
    /// Create a tenant; prints its bearer token once.
    Create {
        id: String,
        #[arg(long)]
        display_name: Option<String>,
        #[command(flatten)]
        quota: FleetQuotaArgs,
    },
    List,
    Get {
        id: String,
    },
    /// The calling tenant's own record (with a tenant token).
    Me,
    /// Change quota (only the flags given) and/or enable/disable.
    Update {
        id: String,
        #[command(flatten)]
        quota: FleetQuotaArgs,
        #[arg(long, conflicts_with = "enable")]
        disable: bool,
        #[arg(long)]
        enable: bool,
    },
    Delete {
        id: String,
    },
    RotateToken {
        id: String,
    },
}

#[derive(clap::Args, Debug, Clone, Default)]
struct FleetQuotaArgs {
    #[arg(long)]
    max_vms: Option<u32>,
    #[arg(long)]
    max_vcpus: Option<u64>,
    #[arg(long)]
    max_memory_mib: Option<u64>,
    #[arg(long)]
    max_leased_hosts: Option<u32>,
    /// Total GiB of persistent volumes.
    #[arg(long)]
    max_volume_gib: Option<u64>,
}

impl FleetQuotaArgs {
    fn is_empty(&self) -> bool {
        self.max_vms.is_none()
            && self.max_vcpus.is_none()
            && self.max_memory_mib.is_none()
            && self.max_leased_hosts.is_none()
            && self.max_volume_gib.is_none()
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "max_vms": self.max_vms,
            "max_vcpus": self.max_vcpus,
            "max_memory_mib": self.max_memory_mib,
            "max_leased_hosts": self.max_leased_hosts,
            "max_volume_gib": self.max_volume_gib,
        })
    }
}

#[derive(Subcommand)]
enum FleetLeaseCommand {
    /// Lease a Mac (the smallest free one that fits, or `--node`).
    Create {
        /// Operator only: the tenant to lease for.
        #[arg(long)]
        tenant: Option<String>,
        #[arg(long)]
        node: Option<String>,
        /// Lease length in hours (at least 24); omitted runs until released.
        #[arg(long)]
        hours: Option<i64>,
        #[arg(long)]
        min_vcpus: Option<u32>,
        #[arg(long)]
        min_memory_mib: Option<u64>,
        /// Only Macs with nested virtualization (M3 or later).
        #[arg(long)]
        nested: bool,
        #[arg(long = "node-selector", value_parser = parse_label)]
        node_selector: Vec<(String, String)>,
    },
    List {
        #[arg(long)]
        tenant: Option<String>,
        /// `active` or `released`.
        #[arg(long)]
        state: Option<String>,
    },
    Get {
        id: String,
    },
    /// End a lease (not before its 24-hour minimum, unless an operator passes `--force`).
    Release {
        id: String,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum SigninCommand {
    /// Store the sign-in; the password is prompted for (echo off) or read
    /// from stdin when it isn't a terminal.
    Set {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Username typed before the password by `--mode username`/`username_tab`.
        #[arg(long = "user")]
        username: Option<String>,
    },
    /// Whether a sign-in is stored, and its username (never the password).
    Status {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Remove the stored sign-in.
    Clear {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Type the stored sign-in into the VM's display.
    Type {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// password, username (username, Enter, password) or username_tab.
        #[arg(long, default_value = "password")]
        mode: String,
        /// Don't press Enter after the password.
        #[arg(long)]
        no_submit: bool,
    },
}

#[derive(Subcommand)]
enum QgaCommand {
    /// guest-ping over the VM's QGA unix socket.
    Ping {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Run PowerShell (-Command) inside the guest via QGA guest-exec. Exits with PowerShell's status.
    Powershell {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Raw guest-exec (path + args). Exits with the program's status.
    Exec {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        path: String,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Open an inbound Windows firewall port (live PowerShell).
    FirewallOpen {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        name: String,
        #[arg(long)]
        port: u16,
        #[arg(long, default_value = "tcp")]
        protocol: String,
        #[arg(long)]
        timeout_seconds: Option<u64>,
    },
    /// Remove a Windows firewall rule by display name.
    FirewallClose {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        name: String,
        #[arg(long)]
        timeout_seconds: Option<u64>,
    },
}

#[derive(Subcommand)]
enum MigrateCommand {
    /// Start a live migration to `destination` (a `tcp:host:port` or
    /// `unix:/path` URI -- `exec:` is rejected by the same shared allowlist
    /// the REST route validates against). Requires the VM to already be
    /// Running; both QEMU and Cloud Hypervisor sources are supported.
    Start {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        destination: String,
        /// "pre-copy" (default) or "post-copy".
        #[arg(long, default_value = "pre-copy")]
        mode: String,
        #[arg(long)]
        bandwidth_mbps: Option<u64>,
        #[arg(long)]
        max_downtime_ms: Option<u64>,
        #[arg(long)]
        multifd_channels: Option<u8>,
    },
    /// Poll migration progress. QEMU only -- Cloud Hypervisor's
    /// send-migration is fire-and-forget and exposes no status-polling
    /// primitive (see docs/runtime-boundary.md); this errors clearly for a
    /// Cloud Hypervisor VM rather than hanging or guessing.
    Status {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Cancel an in-flight migration. QEMU only, same reason as `status`.
    Cancel {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Target-side QEMU migrate-incoming receivers
    /// (`POST/DELETE /v1/migration/receivers…`). Pair with `migrate start`
    /// on the source after `activate`.
    Receiver {
        #[command(subcommand)]
        command: MigrateReceiverCommand,
    },
}

#[derive(Subcommand)]
enum MigrateReceiverCommand {
    /// Reserve a QEMU incoming receiver on this host. REST equivalent:
    /// `POST /v1/migration/receivers`.
    Create {
        /// Shared disk path both hosts already open (receiver does not copy it).
        #[arg(long)]
        disk: PathBuf,
        #[arg(long, default_value = "raw")]
        disk_format: String,
        #[arg(long)]
        vcpus: u8,
        #[arg(long)]
        memory_mib: u64,
        /// Empty or `host`. Other CPU models are rejected.
        #[arg(long, default_value = "")]
        cpu_model: String,
        /// Empty or a `q35...` machine type.
        #[arg(long, default_value = "")]
        machine: String,
        #[arg(long, default_value = "0.0.0.0")]
        listen_host: String,
        /// Address the source dials. Required when `listen_host` is a wildcard.
        #[arg(long, default_value = "")]
        advertise_host: String,
        /// `0` binds an ephemeral port.
        #[arg(long, default_value_t = 0)]
        listen_port: u16,
        #[arg(long)]
        expires_in_seconds: Option<u64>,
    },
    /// Arm `migrate-incoming` with the receiver's token. REST equivalent:
    /// `POST /v1/migration/receivers/{id}/activate`.
    Activate {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        token: String,
    },
    /// Tear down a receiver reservation. REST equivalent:
    /// `DELETE /v1/migration/receivers/{id}`.
    Delete {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
}

#[derive(Subcommand)]
enum HotplugCommand {
    /// Add unrealized vCPUs reserved via `max_vcpus` at create time.
    /// REST: `POST /v1/vms/{id}/hotplug/cpu`.
    Cpu {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        add_vcpus: u8,
    },
    /// Add RAM as a new DIMM into slots reserved via `max_memory_mib`.
    /// REST: `POST /v1/vms/{id}/hotplug/memory`.
    Memory {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        add_memory_mib: u64,
    },
    /// Hot-add a virtio-net NIC (bridged or bridge-less direct). Exactly one
    /// of `--bridge` or `--outer` is required. REST:
    /// `POST /v1/vms/{id}/hotplug/nic`.
    Nic {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        bridge: Option<String>,
        #[arg(long)]
        mac: Option<String>,
        /// Outer device for bridge-less direct attach (mutually exclusive with `--bridge`).
        #[arg(long)]
        outer: Option<String>,
        #[arg(long)]
        netns_path: Option<String>,
        /// Direct attach mode: `peer-veth` (default) or `l2-uplink`.
        #[arg(long, default_value = "peer-veth")]
        mode: String,
        /// Guest IPv4 addresses for `l2-uplink` ARP steering (repeatable).
        #[arg(long)]
        guest_ip: Vec<String>,
    },
    /// Hot-remove an extra NIC by MAC or tap name and delete its TAP. REST:
    /// `POST /v1/vms/{id}/hotplug/nic/unplug`.
    NicUnplug {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long, required_unless_present = "tap", conflicts_with = "tap")]
        mac: Option<String>,
        #[arg(long)]
        tap: Option<String>,
    },
    /// Hot-add a virtiofs share. REST: `POST /v1/vms/{id}/hotplug/share`.
    Share {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        host_path: PathBuf,
        #[arg(long, default_value_t = false)]
        read_only: bool,
    },
}

#[derive(Subcommand)]
enum SandboxCommand {
    /// Create a sandbox from a JSON `SandboxCreateRequest` file. REST:
    /// `POST /v1/sandboxes`.
    Create {
        #[arg(long)]
        spec: PathBuf,
    },
    /// List sandboxes (FluxVm backend or workspace with `sandbox-proxy.json`).
    /// REST: `GET /v1/sandboxes`.
    List,
    /// Run a container image in its own lightweight VM (vz, macOS), print its
    /// console and exit with its exit code: `fluxctl sandbox run alpine:3.22 --rm -- echo hi`.
    /// REST: `POST /v1/sandboxes` with `oci`, then `GET /v1/sandboxes/{id}/logs`.
    Run(Box<sandbox_run::RunArgs>),
    /// A sandbox's console tail, with a container sandbox's exit code. REST:
    /// `GET /v1/sandboxes/{id}/logs`.
    Logs {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long, default_value_t = 200)]
        lines: usize,
    },
    /// A native container sandbox (`--runtime container`) as the systemd unit it runs as, with the runtime decision and
    /// its live state. REST: `GET /v1/sandboxes/{id}/inspect`.
    Inspect {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Print only the unit file, ready to copy.
        #[arg(long)]
        unit: bool,
    },
    /// What this host supports for `--runtime container` and `--runtime vm`, with how to fix what is missing.
    /// REST: `GET /v1/sandbox/runtimes`.
    Runtimes,
    /// Fill the warm `vz` sandbox pool to COUNT slots in the daemon's
    /// background (macOS; needs --server). REST: `POST /v1/sandboxes/warm`.
    Warm {
        #[arg(long)]
        count: usize,
    },
    /// Sandbox counts, warm-pool state and host memory pressure. REST:
    /// `GET /v1/sandboxes/density`.
    Density,
    /// Snapshot sandbox disk/state to a host path. REST:
    /// `POST /v1/sandboxes/{id}/snapshot`.
    Snapshot {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        path: PathBuf,
    },
    /// Read a file from the sandbox guest over vsock. REST:
    /// `POST /v1/sandboxes/{id}/fs/read`.
    FsRead {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        path: String,
    },
    /// Write a local file into the sandbox guest over vsock. REST:
    /// `POST /v1/sandboxes/{id}/fs/write`.
    FsWrite {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Destination path inside the guest.
        #[arg(long)]
        path: String,
        /// Local file to upload.
        #[arg(long)]
        local: PathBuf,
        /// Unix permission bits of the guest file, octal, e.g. `600`.
        #[arg(long, value_parser = agent_session::parse_octal)]
        mode: Option<u32>,
    },
    /// Run a command in the sandbox guest over vsock. REST:
    /// `POST /v1/sandboxes/{id}/process`.
    Process {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// Run a command in an isolated copy of the sandbox and keep the result
    /// as a pending changeset; the sandbox itself is not touched. REST:
    /// `POST /v1/sandboxes/{id}/speculate`.
    Speculate {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        /// Directory to diff (repeatable). Required for VM sandboxes.
        #[arg(long = "path")]
        paths: Vec<String>,
        /// Seconds the changeset stays decidable (default 3600, max 86400).
        #[arg(long)]
        ttl_seconds: Option<u64>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<String>,
    },
    /// List a sandbox's changesets. REST: `GET /v1/sandboxes/{id}/changesets`.
    Changesets {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Show one changeset. REST: `GET /v1/sandboxes/{id}/changesets/{cs}`.
    Changeset {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        cs: Uuid,
    },
    /// Approve a pending changeset. REST: `POST .../changesets/{cs}/approve`.
    Approve {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        cs: Uuid,
    },
    /// Reject a changeset and drop its staged files. REST:
    /// `POST .../changesets/{cs}/reject`.
    Reject {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        cs: Uuid,
    },
    /// Apply an approved changeset to the real sandbox (refuses on conflict).
    /// REST: `POST .../changesets/{cs}/apply`.
    Apply {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        cs: Uuid,
    },
}

/// The branch `wanted` names on the daemon.
async fn remote_branch(r: &remote::Remote, wanted: &str) -> Result<Uuid> {
    if let Ok(id) = wanted.parse() {
        return Ok(id);
    }
    let list = r.call(reqwest::Method::GET, "/v1/branches", None).await?;
    let items = list["items"].as_array().cloned().unwrap_or_default();
    named_ref::pick("branch", "fluxctl branch list", &items, wanted)
}

/// The branch `wanted` names in the local state directory.
async fn local_branch(m: &fluxvm_scheduler::VmManager, wanted: &str) -> Result<Uuid> {
    if let Ok(id) = wanted.parse() {
        return Ok(id);
    }
    let items: Vec<serde_json::Value> = m
        .list_branches(None)
        .await?
        .iter()
        .map(serde_json::to_value)
        .collect::<std::result::Result<_, _>>()?;
    named_ref::pick("branch", "fluxctl branch list", &items, wanted)
}

#[derive(Subcommand)]
enum BranchCommand {
    /// Checkpoint a running vz guest (it keeps running; held briefly for the save).
    Create {
        #[arg(value_parser = output::parse_vm_ref)]
        vm: Uuid,
        name: String,
        /// `key=value`, repeatable.
        #[arg(long = "label")]
        labels: Vec<String>,
    },
    /// List branches: all of them, or one VM's.
    List {
        #[arg(value_parser = output::parse_vm_ref)]
        vm: Option<Uuid>,
    },
    /// One branch. REST: `GET /v1/branches/{id}`.
    Show {
        /// Branch id, name, or at least 4 characters of the id.
        #[arg(value_name = "BRANCH")]
        id: String,
    },
    /// Delete a branch; VMs started from it keep running. REST: `DELETE /v1/branches/{id}`.
    Delete {
        /// Branch id, name, or at least 4 characters of the id.
        #[arg(value_name = "BRANCH")]
        id: String,
    },
    /// Compare two branches: saved sizes, lineage and labels. REST: `GET /v1/branches/{a}/diff/{b}`.
    Diff {
        /// Branch id, name, or id prefix.
        a: String,
        /// Branch id, name, or id prefix.
        b: String,
    },
    /// Write a branch to a new directory on this host as a bundle. The bundle holds the guest's agent token like its
    /// disk does, so it is owner-only. REST: `POST /v1/branches/{id}/export`.
    Export {
        /// Branch id, name, or at least 4 characters of the id.
        #[arg(value_name = "BRANCH")]
        id: String,
        /// Directory to create (must not exist).
        path: std::path::PathBuf,
    },
    /// Import a bundle as a new branch. A saved state restores only on a Mac of the same hardware model and a
    /// compatible macOS. REST: `POST /v1/branches/import`.
    Import {
        path: std::path::PathBuf,
        /// Name for the imported branch (default: the bundle's).
        #[arg(long)]
        name: Option<String>,
    },
    /// Remove old branches by policy. Shows what would go; nothing is deleted without `--yes`. A branch labelled
    /// `fluxvm.dev/keep=true` is never removed.
    Prune {
        /// Keep the newest N branches (in scope); the rest are candidates.
        #[arg(long)]
        keep_last: Option<usize>,
        /// Only branches older than this: seconds, or with a suffix s, m, h, d (`7d`).
        #[arg(long, value_parser = parse_age_secs)]
        older_than: Option<u64>,
        /// Only branches taken from this VM.
        #[arg(long, value_parser = output::parse_vm_ref)]
        source: Option<Uuid>,
        /// Only branches whose name starts with this.
        #[arg(long)]
        name_prefix: Option<String>,
        /// Actually delete (default is a dry run).
        #[arg(long, default_value_t = false)]
        yes: bool,
    },
    /// Start N new VMs from a branch, as `fork-vm` does (same identity, network and readiness flags).
    Start {
        /// Branch id, name, or at least 4 characters of the id.
        #[arg(value_name = "BRANCH")]
        id: String,
        #[arg(short = 'n', long, default_value_t = 1)]
        count: u32,
        /// Names are `<prefix>-<n>` (default `<branch name>`).
        #[arg(long)]
        prefix: Option<String>,
        #[arg(long, value_parser = ["unique", "best-effort", "preserve"])]
        identity: Option<String>,
        #[arg(long, value_parser = ["auto", "isolated", "none", "preserve"])]
        network: Option<String>,
        #[arg(long)]
        parallel: Option<u8>,
        #[arg(long)]
        ready: Option<String>,
        #[arg(long)]
        ready_timeout: Option<u32>,
        #[arg(long = "hook")]
        hooks: Vec<String>,
    },
}

/// `90`, `90s`, `15m`, `12h` or `7d`, as seconds.
fn parse_age_secs(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (num, mult) = match s.chars().last() {
        Some('s') => (&s[..s.len() - 1], 1),
        Some('m') => (&s[..s.len() - 1], 60),
        Some('h') => (&s[..s.len() - 1], 3600),
        Some('d') => (&s[..s.len() - 1], 86_400),
        _ => (s, 1),
    };
    num.parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mult))
        .ok_or_else(|| format!("not a duration: {s} (use seconds or a suffix s, m, h, d)"))
}

#[derive(Subcommand)]
enum TemplateCommand {
    List,
    Show {
        name: String,
    },
    /// Save a template from a spec file or an existing VM's spec.
    Save {
        name: String,
        #[arg(long, conflicts_with = "from_vm", required_unless_present = "from_vm")]
        spec: Option<PathBuf>,
        #[arg(long, value_parser = output::parse_vm_ref)]
        from_vm: Option<Uuid>,
        #[arg(long)]
        description: Option<String>,
        /// Overwrite an existing template of the same name.
        #[arg(long, default_value_t = false)]
        replace: bool,
    },
    Delete {
        name: String,
    },
    /// Create a VM from a template.
    Create {
        template: String,
        vm_name: String,
        /// Label for the new VM (repeatable): `--label env=dev`.
        #[arg(long = "label", value_parser = parse_label_pair)]
        labels: Vec<(String, String)>,
    },
}

/// `fluxctl input` arguments as a JSON action list: each argument is one action object (or a list of them), then
/// `--text` as a `type` action.
/// Reads a secret from the terminal with echo off, or the first line of stdin when it isn't a terminal.
fn read_secret(prompt: &str) -> Result<String> {
    use std::io::{BufRead, IsTerminal, Write};
    let stdin = std::io::stdin();
    let mut line = String::new();
    if stdin.is_terminal() {
        eprint!("{prompt}");
        std::io::stderr().flush().ok();
        let fd = libc::STDIN_FILENO;
        // SAFETY: termios is plain data filled in by tcgetattr on a valid fd.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut saved) } != 0 {
            return Err(std::io::Error::last_os_error()).context("reading terminal mode");
        }
        let mut quiet = saved;
        quiet.c_lflag &= !libc::ECHO;
        quiet.c_lflag |= libc::ECHONL;
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) };
        let read = stdin.lock().read_line(&mut line);
        unsafe { libc::tcsetattr(fd, libc::TCSANOW, &saved) };
        read.context("reading password")?;
    } else {
        stdin
            .lock()
            .read_line(&mut line)
            .context("reading password from stdin")?;
    }
    let secret = line.trim_end_matches(['\r', '\n']).to_string();
    if secret.is_empty() {
        anyhow::bail!("empty password");
    }
    Ok(secret)
}

fn input_actions(args: &[String], text: Option<String>) -> Result<Vec<serde_json::Value>> {
    let mut out = Vec::new();
    for a in args {
        match serde_json::from_str(a).with_context(|| format!("not a JSON input action: {a}"))? {
            serde_json::Value::Array(list) => out.extend(list),
            v @ serde_json::Value::Object(_) => out.push(v),
            _ => anyhow::bail!("an input action is a JSON object: {a}"),
        }
    }
    if let Some(t) = text {
        out.push(serde_json::json!({"action": "type", "text": t}));
    }
    if out.is_empty() {
        anyhow::bail!("give at least one JSON action or --text");
    }
    Ok(out)
}

fn parse_label_pair(s: &str) -> Result<(String, String)> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_string(), v.to_string())),
        _ => anyhow::bail!("expected key=value, got '{s}'"),
    }
}

#[derive(Subcommand)]
enum ContextCommand {
    /// Saved contexts (tokens are never printed).
    List,
    /// Save or overwrite a context.
    Add {
        name: String,
        #[arg(long)]
        server: String,
        #[arg(long, conflicts_with = "token_keychain")]
        token: Option<String>,
        /// Read the token from this Keychain generic-password service (account: the context name) instead of storing
        /// it, e.g. after `security add-generic-password -s fluxvm-api -a NAME -w`.
        #[arg(long)]
        token_keychain: Option<String>,
    },
    /// Make a context current.
    Use {
        name: String,
    },
    /// Print the current context.
    Current,
    /// Clear the current context (back to local mode).
    Unset,
    Delete {
        name: String,
    },
}

/// The limits `disk throttle` asks for; `None` when every flag is unset.
#[allow(clippy::too_many_arguments)]
fn disk_throttle(
    iops_total: Option<u64>,
    iops_read: Option<u64>,
    iops_write: Option<u64>,
    bps_total: Option<u64>,
    bps_read: Option<u64>,
    bps_write: Option<u64>,
    iops_total_max: Option<u64>,
    bps_total_max: Option<u64>,
    burst_seconds: Option<u64>,
) -> Option<fluxvm_core::model::DiskThrottle> {
    let t = fluxvm_core::model::DiskThrottle {
        iops_total,
        iops_read,
        iops_write,
        bps_total,
        bps_read,
        bps_write,
        iops_total_max,
        bps_total_max,
        burst_seconds,
    };
    (!t.is_empty()).then_some(t)
}

fn parse_quiesce(s: &str) -> Result<fluxvm_core::model::BackupQuiesce, String> {
    serde_json::from_value(serde_json::Value::String(s.to_string()))
        .map_err(|_| format!("{s:?}: use auto, required or never"))
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum DiskCommand {
    /// Root disk plus every data disk.
    List {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Create a data disk, attach an existing image file or block
    /// device with --path, or overlay a shared image with --backing (QEMU);
    /// hot-added when the VM is running. On vz the disk applies at the next
    /// start (a USB image disk at once), and --url attaches an NBD export.
    Attach {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        name: String,
        #[arg(long, required_unless_present_any = ["path", "backing", "url", "from_vm"], conflicts_with_all = ["path", "backing", "url", "from_vm"])]
        size_gib: Option<u64>,
        /// Existing qcow2/raw file or block device; detach leaves it in place.
        #[arg(long, conflicts_with_all = ["backing", "url"])]
        path: Option<PathBuf>,
        /// qcow2/raw image to put a new qcow2 overlay on; never written.
        #[arg(long)]
        backing: Option<PathBuf>,
        /// vz: image (default), block (--path /dev/diskN) or nbd (--url).
        #[arg(long, value_parser = ["image", "block", "nbd"])]
        kind: Option<String>,
        /// vz: nbd://host:port/export or nbd+unix:///export?socket=PATH.
        #[arg(long, conflicts_with = "backing")]
        url: Option<String>,
        /// Attach a point-in-time copy of a disk of this flux-vm VM (it keeps running).
        #[arg(long, value_parser = output::parse_vm_ref, conflicts_with_all = ["path", "backing", "url"])]
        from_vm: Option<Uuid>,
        /// With --from-vm: which disk to copy (root or a data disk name). Default root.
        #[arg(long, requires = "from_vm")]
        from_disk: Option<String>,
        /// vz: attach read-only.
        #[arg(long)]
        read_only: bool,
        /// vz: host caching of an image file.
        #[arg(long, value_parser = ["automatic", "cached", "uncached"])]
        caching: Option<String>,
        /// vz: full (default), fsync (image files) or none.
        #[arg(long, value_parser = ["full", "fsync", "none"])]
        sync: Option<String>,
        /// vz: virtio (default), nvme or usb.
        #[arg(long, value_parser = ["virtio", "nvme", "usb"])]
        controller: Option<String>,
        /// vz, usb controller, hot-attach only: the XHCI bus (0-based; see `create --usb-controllers`).
        #[arg(long)]
        usb_bus: Option<u8>,
        /// QEMU: scsi (default), virtio-blk, or vhost-user-blk (served by
        /// qemu-storage-daemon; needs shareable guest memory to hot-add).
        #[arg(long, value_parser = ["scsi", "virtio-blk", "vhost-user-blk"])]
        bus: Option<String>,
        /// QEMU: io_uring, native (needs --cache none|directsync) or threads.
        #[arg(long, value_parser = ["io_uring", "native", "threads"])]
        aio: Option<String>,
        /// QEMU: host cache mode (default writeback).
        #[arg(long, value_parser = ["none", "writeback", "writethrough", "directsync", "unsafe"])]
        cache: Option<String>,
        /// QEMU virtio-blk/vhost-user-blk: a dedicated iothread.
        #[arg(long)]
        iothread: bool,
        /// QEMU virtio-blk/vhost-user-blk: virtio queues (1-64).
        #[arg(long)]
        queues: Option<u16>,
    },
    /// Grow `root` or a data disk (live or stopped).
    Resize {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        name: String,
        #[arg(long)]
        size_gib: u64,
    },
    /// Unplug and delete a data disk.
    Detach {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        name: String,
    },
    /// QEMU: set the IOPS/bandwidth limits of `root` or a data disk (live
    /// when running). No limit flags lifts them all.
    Throttle {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        name: String,
        #[arg(long)]
        iops_total: Option<u64>,
        #[arg(long)]
        iops_read: Option<u64>,
        #[arg(long)]
        iops_write: Option<u64>,
        /// Bytes per second.
        #[arg(long)]
        bps_total: Option<u64>,
        #[arg(long)]
        bps_read: Option<u64>,
        #[arg(long)]
        bps_write: Option<u64>,
        #[arg(long)]
        iops_total_max: Option<u64>,
        #[arg(long)]
        bps_total_max: Option<u64>,
        #[arg(long)]
        burst_seconds: Option<u64>,
    },
}

#[derive(clap::Args)]
struct ForkArgs {
    #[arg(value_parser = output::parse_vm_ref)]
    id: Uuid,
    #[arg(short = 'n', long, default_value_t = 1)]
    count: u32,
    /// Child names are `<prefix>-<n>` (default `<vm>-fork`).
    #[arg(long)]
    prefix: Option<String>,
    /// `unique` (default): fail the fork unless every child's identity reset is confirmed;
    /// `best-effort`: log a failed reset and keep the child; `preserve`: reset nothing.
    #[arg(long, value_parser = ["unique", "best-effort", "preserve"])]
    identity: Option<String>,
    /// `auto` (default), `isolated`, `none` or `preserve`; see docs/fork-and-restore.md.
    #[arg(long, value_parser = ["auto", "isolated", "none", "preserve"])]
    network: Option<String>,
    /// Children restored at the same time (vz; default min(count, 8)).
    #[arg(long)]
    parallel: Option<u8>,
    /// Ready when: `running` (default), `agent`, `exec`, `tcp:<port>` or `http:<port>[/path]`, probed inside
    /// each child.
    #[arg(long)]
    ready: Option<String>,
    /// Seconds a child may take to become ready, hooks included (default 60).
    #[arg(long)]
    ready_timeout: Option<u32>,
    /// A command to run in each child after its identity reset, split on spaces (no shell); repeatable.
    /// Use the REST body for arguments that contain spaces.
    #[arg(long = "hook")]
    hooks: Vec<String>,
}

/// `fluxctl vm <verb>`: the VM verbs under one noun, like `fleet` and `macos-pool`. Each maps onto the existing hyphenated
/// command (`vm clone` is `clone-vm`), which keeps working.
#[derive(Subcommand)]
enum VmCommand {
    /// Rename a VM. Same as `rename-vm`.
    Rename {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        new_name: String,
    },
    /// Copy a stopped VM into a new VM and start it (disk flattened, fresh MAC, own host ports for its forwards,
    /// labels kept). Same as `clone-vm`.
    Clone {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        new_name: String,
    },
    /// Fork a running VM into N running copies from one saved state. Same as `fork-vm`.
    Fork(ForkArgs),
    /// Guest operations over the QEMU guest agent: `info`, `ssh-key add|rm|ls`, `set-password`, `time-sync`. Needs `qga.enabled`.
    Guest {
        #[command(subcommand)]
        command: guest_cmd::GuestCommand,
    },
}

/// The old hyphenated spelling of a `vm` verb, if `cmd` is one: `(old, new)`. Used for the one-line hint.
fn renamed_verb(cmd: &Command) -> Option<(&'static str, &'static str)> {
    match cmd {
        Command::RenameVm { .. } => Some(("rename-vm", "vm rename")),
        Command::CloneVm { .. } => Some(("clone-vm", "vm clone")),
        Command::ForkVm(_) => Some(("fork-vm", "vm fork")),
        _ => None,
    }
}

/// Rewrites `vm <verb>` into the command it names, so there is one implementation of each verb.
fn lift_vm_group(cmd: Command) -> Command {
    match cmd {
        Command::Vm { command } => match command {
            VmCommand::Rename { id, new_name } => Command::RenameVm { id, new_name },
            VmCommand::Clone { id, new_name } => Command::CloneVm { id, new_name },
            VmCommand::Fork(a) => Command::ForkVm(a),
            VmCommand::Guest { command } => Command::Guest { command },
        },
        other => other,
    }
}

#[derive(Subcommand)]
enum MacosPoolCommand {
    /// The enrolled slots.
    List,
    /// Whether a checkout can restore right now (the Mac's login session must be unlocked) and how many slots are free.
    Status,
    /// Save a running, set-up, logged-in macOS guest's state as the slot's pristine copy, then stop it.
    Enroll {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Restore a free slot (409 when none is free, 503 when the Mac's session is locked). Needs an unlocked login session.
    Checkout,
    /// Stop a checked-out slot; the next checkout restores the pristine state again.
    Return {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
}

#[derive(Subcommand)]
enum CnpCommand {
    List,
    Get {
        name: String,
    },
    Apply {
        #[arg(long)]
        spec: PathBuf,
    },
    Delete {
        name: String,
    },
}

#[derive(Subcommand)]
enum IdentityCommand {
    List,
}

#[derive(Subcommand)]
enum DataplaneCommand {
    Health,
    Ipcache,
    /// Netns-sandbox `/28` IPAM pool utilization (capacity, allocated, free,
    /// and whether it's near exhaustion) — see docs/network-fabric.md.
    IpamStatus,
    RefreshDns,
    /// Show the VM-edge migration gate and schema generation.
    MigrationState {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Freeze creation of new flows while preserving established conntrack.
    MigrationQuiesce {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Export a migration-consistent conntrack/observability snapshot.
    MigrationExport {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Import network state on the destination and leave it in restoring mode.
    MigrationRestore {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        input: PathBuf,
    },
    /// Re-enable new flows after destination cutover, or cancel source quiesce.
    MigrationResume {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
}

#[derive(Subcommand)]
enum HubbleCommand {
    /// Packet flows (Hubble-style). Color by default; `--output plain` / `normal` for no ANSI.
    Observe {
        /// color | plain | normal | json
        #[arg(long, default_value = "color")]
        output: String,
        /// One-line summaries vs full hop path.
        #[arg(long, short = 'd')]
        detailed: bool,
        #[arg(long, default_value_t = 64)]
        limit: usize,
        /// FORWARDED | DROPPED | AUDIT | all
        #[arg(long, default_value = "all")]
        verdict: String,
        /// tcp | udp | icmp | all
        #[arg(long, default_value = "all")]
        protocol: String,
    },
    /// Alias for `observe --detailed`.
    Flow {
        #[arg(long, default_value = "color")]
        output: String,
        #[arg(long, default_value_t = 64)]
        limit: usize,
        #[arg(long, default_value = "all")]
        verdict: String,
        #[arg(long, default_value = "all")]
        protocol: String,
    },
    Endpoints,
}

#[derive(Subcommand)]
enum NetworkCommand {
    /// Declared VM network policy. REST: `GET /v1/vms/{id}/network/policy`.
    Policy {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Replace the VM network policy from a JSON file. REST:
    /// `POST /v1/vms/{id}/network/policy`.
    SetPolicy {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        spec: PathBuf,
    },
    /// Outbound policy of the VM's QEMU process, the policy that governs a user-mode (slirp) guest.
    /// REST: `GET /v1/vms/{id}/network/egress`.
    Egress {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Set the QEMU-process egress policy: `--mode allowlist --allow 10.0.0.0/8:tcp/5151 --allow 0.0.0.0/0:udp/53`,
    /// or `--spec policy.json`. Applies at once to a running VM. REST: `PUT /v1/vms/{id}/network/egress`.
    EgressSet {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// loopback | allowlist | audit | open
        #[arg(long, default_value = "allowlist")]
        mode: String,
        /// `cidr`, `cidr:tcp/443` or `cidr:udp/53`; repeatable.
        #[arg(long = "allow")]
        allow: Vec<String>,
        /// JSON policy file (overrides --mode/--allow).
        #[arg(long)]
        spec: Option<PathBuf>,
    },
    /// Back to the node default egress policy. REST: `DELETE /v1/vms/{id}/network/egress`.
    EgressClear {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// What the guest tried to reach and was refused (or, in audit mode, would be).
    /// REST: `GET /v1/vms/{id}/network/egress/observed`.
    EgressObserved {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Rules that would allow what was observed; `--apply` adds them and switches to an allow-list.
    /// REST: `POST /v1/vms/{id}/network/egress/suggest`.
    EgressSuggest {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        apply: bool,
    },
    /// Node-wide default egress policy. REST: `GET /v1/network/egress/defaults`.
    EgressDefaults,
    /// Replace the node default; `--apply-running` re-programs running VMs that have no policy of their own.
    /// REST: `PUT /v1/network/egress/defaults`.
    EgressSetDefaults {
        #[arg(long, default_value = "loopback")]
        mode: String,
        #[arg(long = "allow")]
        allow: Vec<String>,
        #[arg(long)]
        apply_running: bool,
    },
    /// Declared + group-merged effective policy. REST:
    /// `GET /v1/vms/{id}/network/effective`.
    Effective {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Dataplane attachment status for the VM. REST:
    /// `GET /v1/vms/{id}/network/status`.
    Status {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Per-VM dataplane counters. REST: `GET /v1/vms/{id}/network/stats`.
    Stats {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// Recent flows for the VM. REST: `GET /v1/vms/{id}/network/flows`.
    Flows {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
}

#[derive(Subcommand)]
enum GroupCommand {
    List,
    Get {
        name: String,
    },
    Set {
        name: String,
        #[arg(long)]
        label: Vec<String>,
        #[arg(long)]
        allow_cidr: Vec<String>,
        #[arg(long)]
        deny_cidr: Vec<String>,
        #[arg(long)]
        allow_port: Vec<String>,
        #[arg(long)]
        default_allow: Option<bool>,
        #[arg(long)]
        allow_icmp: bool,
        #[arg(long)]
        priority: Option<u32>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        max_egress_mbps: Option<u32>,
        #[arg(long)]
        max_egress_pps: Option<u32>,
    },
    Delete {
        name: String,
    },
}

#[derive(Subcommand)]
enum ImageCommand {
    /// Push a raw or qcow2 disk file to `registry/repo:tag` as a one-layer OCI artifact.
    Push {
        file: PathBuf,
        reference: String,
        /// `raw` or `qcow2` (detected from the file when omitted; must agree with it).
        #[arg(long)]
        format: Option<String>,
        /// `arm64` or `amd64` (default: this host's).
        #[arg(long)]
        arch: Option<String>,
        /// Upload chunk size in MiB (default 64; larger files are sent in several requests).
        #[arg(long)]
        chunk_mib: Option<usize>,
    },
    /// Pull a disk artifact `registry/repo:tag` (or `@sha256:…`) into the new file `out`.
    PullDisk { reference: String, out: PathBuf },
    /// Registry management: inspect, tags, tag, rm, referrers, attach, index create. See docs/oci-registry-tools.md.
    #[command(flatten)]
    Mgmt(image_mgmt::ImageCommand),
    /// Supply-chain checks: sbom, sign, verify, scan, policy. See docs/image-supply-chain.md.
    #[command(flatten)]
    Supply(image_supply::SupplyCommand),
}

/// `fluxctl image`: client-side only (registry and local files), so it never needs the daemon.
async fn run_image(
    command: ImageCommand,
    format: output::OutputFormat,
    state_dir: Option<PathBuf>,
) -> Result<()> {
    let out = match command {
        ImageCommand::Mgmt(c) => return image_mgmt::run(c, format).await,
        ImageCommand::Supply(c) => return image_supply::run(c, format, state_dir).await,
        ImageCommand::Push {
            file,
            reference,
            format,
            arch,
            chunk_mib,
        } => {
            let opts = image::oci_push::PushOptions {
                format: format
                    .as_deref()
                    .map(image::oci_push::DiskFormat::parse)
                    .transpose()?,
                architecture: arch,
                chunk_size: chunk_mib.map_or(0, |m| m.saturating_mul(1024 * 1024)),
                annotations: Default::default(),
            };
            serde_json::to_value(
                image::oci_push::push(&file, &reference, registry_credentials_from_env(), &opts)
                    .await
                    .with_context(|| format!("pushing {} to {reference}", file.display()))?,
            )?
        }
        ImageCommand::PullDisk { reference, out } => serde_json::to_value(
            image::oci_push::pull_disk(&reference, &out, registry_credentials_from_env())
                .await
                .with_context(|| format!("pulling {reference}"))?,
        )?,
    };
    println!("{}", output::json_pretty(&out)?);
    Ok(())
}

#[derive(Subcommand)]
enum VmImageCommand {
    /// Push a disk file or a VM directory (e.g. a macOS template: disk.raw, hardware.bin, auxiliary.bin) to
    /// `registry/repo:tag`. Per-VM identity (identity.bin, generic-id.bin, vz-mac), saved state and logs stay behind.
    Push {
        src: PathBuf,
        reference: String,
        /// Chunk size in MiB (1-512, default 64).
        #[arg(long)]
        chunk_mib: Option<usize>,
        /// A file name to leave out (repeatable).
        #[arg(long)]
        exclude: Vec<String>,
        /// `linux` or `macos` (detected when omitted).
        #[arg(long)]
        os: Option<String>,
        /// A human name stored in the image (`org.opencontainers.image.title`).
        #[arg(long)]
        name: Option<String>,
    },
    /// Pull `registry/repo:tag` (or `@sha256:…`) into a new directory; use `<dest>/disk.raw` as a VM's `image`.
    Pull { reference: String, dest: PathBuf },
}

/// `fluxctl vm-image`: client-side only (registry and local files), so it never needs the daemon or a VmManager.
async fn run_vm_image(command: VmImageCommand) -> Result<()> {
    let out = match command {
        VmImageCommand::Push {
            src,
            reference,
            chunk_mib,
            exclude,
            os,
            name,
        } => {
            let opts = image::vm_artifact::PushOptions {
                chunk_size: chunk_mib.map_or(0, |m| m.saturating_mul(1024 * 1024)),
                exclude,
                os,
                name,
                annotations: Default::default(),
            };
            serde_json::to_value(
                image::vm_artifact::push(&src, &reference, registry_credentials_from_env(), &opts)
                    .await
                    .with_context(|| format!("pushing {} to {reference}", src.display()))?,
            )?
        }
        VmImageCommand::Pull { reference, dest } => serde_json::to_value(
            image::vm_artifact::pull(&reference, &dest, registry_credentials_from_env())
                .await
                .with_context(|| format!("pulling {reference}"))?,
        )?,
    };
    println!("{}", output::json_pretty(&out)?);
    Ok(())
}

fn registry_credentials_from_env() -> Option<image::oci_registry::Credentials> {
    let username = std::env::var("FLUXVM_REGISTRY_USER").ok()?;
    let password = std::env::var("FLUXVM_REGISTRY_PASSWORD").unwrap_or_default();
    Some(image::oci_registry::Credentials { username, password })
}

#[derive(Subcommand)]
enum OciCommand {
    /// Pull an image and build its rootfs, e.g. `alpine:3.22` or `ghcr.io/org/app@sha256:…`.
    Pull {
        image: String,
        /// `linux/arm64` (default) or `linux/amd64` (runs under Rosetta).
        #[arg(long)]
        platform: Option<String>,
    },
    /// Load the images of a `docker save` / `podman save` archive (plain, gzip or zstd), so creating them by tag needs no registry.
    Load {
        /// The archive file.
        file: PathBuf,
    },
    /// List cached images, most recently used first.
    Ls,
    /// Remove a cached image by digest, 12+ character digest prefix, or the reference it was pulled as.
    Rm { image: String },
    /// Remove every cached image no sandbox was started from, and every blob no remaining image needs.
    Prune,
}

#[derive(Subcommand)]
enum VzCommand {
    /// What this Mac's Virtualization.framework offers (OS, vmnet, custom Virtio, Secure Boot, Rosetta).
    Host,
    /// Preflight for the `vz` backend on this Mac: Apple silicon, macOS 14+, a signed runner, Rosetta, free disk, the
    /// daemon. Prints a fix for every problem and exits 1 when something fails. Runs locally and needs no daemon.
    Doctor {
        /// Machine-readable output.
        #[arg(long)]
        json: bool,
    },
    /// Apple's newest macOS restore image (what `--image macos --install` uses) and whether it is cached;
    /// `--download` fetches it now (about 25 GB).
    Ipsw {
        #[arg(long)]
        download: bool,
    },
    /// EFI Secure Boot state of a running guest (the pre-boot snapshot while it runs).
    SecureBoot {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
    },
    /// The signed boot attestation of a vz guest's last launch (a host claim, not hardware attestation).
    Attestation {
        #[command(subcommand)]
        command: VzAttestationCommand,
    },
    /// Unplug, reconnect or move a machine's network without a reboot. With no mode, shows the current link. The choice
    /// is kept across restarts until `on`. The guest agent keeps working while the network is off.
    Network {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// `off` unplugs every card (and the egress proxy), `on` restores the configured network, `nat` and `bridge`
        /// move the primary card.
        #[arg(value_parser = ["on", "off", "nat", "bridge"])]
        mode: Option<String>,
        /// Host interface for `bridge`, for example en0.
        #[arg(long, requires = "mode")]
        interface: Option<String>,
    },
    /// Start a stopped macOS guest into macOS Recovery from now on (`on`), or normally again (`off`).
    Recovery {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Display controls of a running guest.
    Display {
        #[command(subcommand)]
        command: VzDisplayCommand,
    },
    /// Driver state and counters of the custom Virtio device; `--reset` asks it to re-negotiate.
    CustomVirtio {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        reset: bool,
    },
    /// USB devices on the VM's controllers. `--physical` lists host accessories granted to FluxVMUSBAccess.app;
    /// `--attach <registry_id>` passes one through (needs `--physical`).
    Usb {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        #[arg(long)]
        physical: bool,
        #[arg(long, requires = "physical")]
        attach: Option<u64>,
    },
}

#[derive(Subcommand)]
enum VzAttestationCommand {
    /// Fetch the VM's attestation and verify its signature. Without `--trusted-key` the key the host serves is used, which
    /// only proves the document is self-consistent; pass the host key you obtained out of band for a real check.
    Verify {
        /// The VM (id, name or unique prefix).
        #[arg(long = "vm", value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Hex ed25519 public key you already trust.
        #[arg(long)]
        trusted_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum VzDisplayCommand {
    /// Ask the host to resize a display of a running guest (macOS 14+). This updates the display's preferred mode; a guest
    /// follows only when a KMS client (compositor) switches its active mode, so a headless guest keeps its current mode.
    Resize {
        #[arg(value_parser = output::parse_vm_ref)]
        id: Uuid,
        /// Pixels, 800..=5120.
        #[arg(long)]
        width: u32,
        /// Pixels, 600..=2880.
        #[arg(long)]
        height: u32,
        /// Display index, 0..=7.
        #[arg(long, default_value_t = 0)]
        display: u32,
        /// Pixels per inch, 72..=300 (macOS guests only).
        #[arg(long)]
        ppi: Option<u32>,
    },
}

#[derive(Subcommand)]
enum VznetCommand {
    /// Networks in use, their subnets and members (`--json` for the raw `GET /v1/vznets`).
    Ls {
        #[arg(long)]
        json: bool,
    },
}

/// Verifies the `GET /v1/vms/{id}/vz/attestation` document with `fluxvm_apple::verify_attestation_hex`, against
/// `trusted_key` when given and otherwise the key the document carries. Errors when the signature does not verify.
fn vz_attestation_verify(
    doc: &serde_json::Value,
    trusted_key: Option<&str>,
) -> Result<serde_json::Value> {
    let served = doc["public_key"]
        .as_str()
        .context("the response has no public_key")?;
    let key = trusted_key.unwrap_or(served);
    let manifest = fluxvm_apple::verify_attestation_hex(&doc["attestation"].to_string(), key)?;
    let trusted = trusted_key.is_some();
    let mut out = serde_json::json!({
        "verified": true,
        "key_source": if trusted { "trusted-key" } else { "host-served" },
        "public_key": key,
        "claim": manifest.claim,
        "manifest": manifest,
    });
    if trusted && !trusted_key.is_some_and(|k| k.trim().eq_ignore_ascii_case(served)) {
        out["note"] = "the host serves a different public key than --trusted-key; the signature matches the trusted one".into();
    }
    if !trusted {
        out["warning"] =
            "verified against the key the host itself served: this checks consistency, not trust; \
                          pass --trusted-key with the host key from an out-of-band source"
                .into();
    }
    Ok(out)
}

/// Body of `POST /v1/vms/{id}/vz/display`; `ppi` is omitted when unset.
fn vz_display_body(width: u32, height: u32, display: u32, ppi: Option<u32>) -> serde_json::Value {
    let mut b = serde_json::json!({"width": width, "height": height, "display": display});
    if let Some(p) = ppi {
        b["ppi"] = p.into();
    }
    b
}

/// `fluxctl vznet ls` as a table.
fn print_vznets(items: &serde_json::Value, json: bool) -> Result<()> {
    if json {
        println!("{}", output::json_pretty(items)?);
        return Ok(());
    }
    let nets = items.as_array().cloned().unwrap_or_default();
    if nets.is_empty() {
        println!("no private networks in use");
        return Ok(());
    }
    println!("{:<24} {:<16} {:<8} MEMBERS", "NETWORK", "SUBNET", "SWITCH");
    for n in nets {
        let s = |k: &str| n[k].as_str().unwrap_or("").to_string();
        let members: Vec<String> = n["members"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| {
                format!(
                    "{}={} ({})",
                    m["vm_name"].as_str().unwrap_or(""),
                    m["address"]
                        .as_str()
                        .unwrap_or("")
                        .split('/')
                        .next()
                        .unwrap_or(""),
                    m["status"].as_str().unwrap_or("")
                )
            })
            .collect();
        println!(
            "{:<24} {:<16} {:<8} {}",
            s("name"),
            s("subnet"),
            if n["switch_running"].as_bool() == Some(true) {
                "up"
            } else {
                "idle"
            },
            members.join(", ")
        );
    }
    Ok(())
}

// Parsed once per invocation, so the size difference costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum CatalogCommand {
    /// Generate a fresh Ed25519 keypair for signing catalog entries. The
    /// private key is only ever printed here — store it yourself (this
    /// project has no opinion on how); put the public key into
    /// config.catalog.trusted_signers to require it going forward.
    Keygen,
    /// Sign a catalog entry and print it as JSON, or append it to
    /// --catalog-file if given (creating the file with an empty array
    /// first if it doesn't exist yet).
    ///
    /// `disable_version_flag` keeps `--version` as the image version
    /// instead of clap's auto-generated flag (same id, debug-assert panic).
    #[command(disable_version_flag = true)]
    Sign {
        /// Base64 Ed25519 private key, as printed by `catalog keygen`.
        #[arg(long)]
        key: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        source: String,
        #[arg(long)]
        sha256: String,
        #[arg(long, default_value = "qcow2")]
        format: String,
        #[arg(long)]
        distro: Option<String>,
        #[arg(long)]
        version: Option<String>,
        #[arg(long)]
        arch: Option<String>,
        /// Which CI pipeline produced these image bytes, e.g.
        /// "github-actions/build-images.yml" -- asserted by you, the
        /// signer, same posture as everything else on this command: not
        /// independently verified against the actual CI system, but
        /// tamper-evident (covered by the signature) once set.
        #[arg(long)]
        build_pipeline: Option<String>,
        /// The specific run/job id within --build-pipeline that produced
        /// this image.
        #[arg(long)]
        build_run_id: Option<String>,
        /// The source commit SHA the build was triggered from.
        #[arg(long)]
        build_commit: Option<String>,
        #[arg(long)]
        catalog_file: Option<PathBuf>,
    },
    /// List every catalog entry, each with a computed `signature_valid` /
    /// `signed_by` (see `GET /v1/images/catalog`). Reads `catalog.json`
    /// directly — works with no `fluxctl serve` running.
    List,
    /// Register a new catalog entry: fetches `source` first if it's a URL,
    /// then hashes whatever actually landed on disk (never trusts a
    /// caller-supplied sha256). The entry starts unsigned — sign it
    /// separately with `catalog sign` if `trusted_signers` is configured.
    Add {
        name: String,
        /// Local path or http(s):// URL.
        #[arg(long)]
        source: String,
        #[arg(long, default_value = "qcow2")]
        format: String,
    },
    /// Remove a catalog entry. Refuses a `read_only` entry — `catalog
    /// unlock` it first.
    Remove { name: String },
    /// Rename a catalog entry. Clears its signature and `signed_at` — a
    /// signature covers the entry's name (see `canonical_payload`), so a
    /// renamed entry's old signature no longer vouches for it. Refuses a
    /// `read_only` entry.
    Rename { name: String, new_name: String },
    /// Clone a catalog entry under a new name. The clone is unsigned, same
    /// reasoning as `rename`.
    Clone { name: String, target_name: String },
    /// Copy a catalog entry's resolved local file to `dest` (fetching it
    /// first if `source` is a URL not yet cached).
    Export { name: String, dest: PathBuf },
    /// Mark a catalog entry read-only, protecting it from `remove`/`rename`
    /// — for a base image other entries get `clone`d from.
    Lock { name: String },
    /// Clear a catalog entry's read-only flag.
    Unlock { name: String },
    /// Remove cached downloads under `state_dir/downloads` that no current
    /// catalog entry's `source` still references by filename.
    Clean,
}

#[derive(Subcommand)]
enum PoolCommand {
    Create {
        #[arg(long)]
        spec: PathBuf,
    },
    List,
    Get {
        name: String,
    },
    /// Claim one ready VM from the pool. The claimed VM is printed at once;
    /// the command then stays to boot its replacement and exits when the
    /// pool is full again. `POST /v1/pools/{name}/claim` against a running
    /// daemon returns without waiting.
    Claim {
        name: String,
        #[arg(long)]
        vm_name: Option<String>,
        #[arg(long)]
        ttl_seconds: Option<u64>,
    },
    /// Change a pool's target size without deleting and recreating it from
    /// the same spec. Growing blocks until the pool actually reaches its
    /// new size, same reasoning (and same `backfill_pool_sync` call) as
    /// `pool create` -- this is a one-shot process, so it can't rely on its
    /// own background backfill task surviving past printing the result.
    /// Shrinking happens synchronously either way: excess ready members are
    /// deleted immediately, not left for a reaper tick.
    Resize {
        name: String,
        #[arg(long)]
        size: usize,
    },
    Delete {
        name: String,
    },
}

/// The program that opens a URL, if this host has a way to show one: `open` on a Mac, `xdg-open` on a Linux desktop.
fn browser_opener(macos: bool, x11: bool, wayland: bool) -> Option<&'static str> {
    if macos {
        Some("/usr/bin/open")
    } else if x11 || wayland {
        Some("xdg-open")
    } else {
        None
    }
}

/// A record read straight from the state directory: one whose VMM has exited is shown stopped.
async fn observed(m: &VmManager, id: uuid::Uuid) -> Result<fluxvm_core::model::VmRecord> {
    let mut vm = m.get(id).await?;
    fluxvm_scheduler::show_exited(&mut vm);
    Ok(vm)
}

async fn manager(cfg: Config) -> Result<Arc<VmManager>> {
    VmManager::new(cfg)
}

/// GET a path on the running daemon at `cfg.listen`. Used by healthz/readyz/metrics.
async fn daemon_get(cfg: &Config, path: &str, token: Option<&str>) -> Result<String> {
    let base = if cfg.listen.starts_with("http://") || cfg.listen.starts_with("https://") {
        cfg.listen.clone()
    } else {
        format!("http://{}", cfg.listen)
    };
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let http = reqwest::Client::new();
    let mut req = http.get(&url);
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("GET {url} (is fluxctl serve running on listen?)"))?;
    let status = resp.status();
    let body = resp.text().await.context("reading daemon response body")?;
    if !status.is_success() {
        anyhow::bail!("GET {url} returned {status}: {body}");
    }
    Ok(body)
}

/// Interactive vsock PTY session with the local TTY in raw mode so
/// keystrokes (Ctrl-C, arrows, …) reach the guest instead of the host shell.
async fn run_console_session(m: &VmManager, id: Uuid, cols: u16, rows: u16) -> Result<()> {
    use fluxvm_guest_protocol::PtyFrame;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (cols, rows) = terminal_size().unwrap_or((cols, rows));
    let _raw = RawTerminal::enter()?;
    let console = m.open_console(id, cols, rows).await?;
    let (mut reader, mut writer) = tokio::io::split(console);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<PtyFrame>(64);
    let writer_task = async move {
        while let Some(frame) = rx.recv().await {
            writer.write_all(&frame.encode()).await?;
            writer.flush().await?;
        }
        Ok::<(), anyhow::Error>(())
    };
    let resize_tx = tx.clone();
    let resize_task = async move {
        let mut winch =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())?;
        let mut last = (cols, rows);
        while winch.recv().await.is_some() {
            if let Some(size) = terminal_size()
                && size != last
            {
                last = size;
                if resize_tx
                    .send(PtyFrame::Resize {
                        cols: size.0,
                        rows: size.1,
                    })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    let stdin_task = async move {
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 1024];
        loop {
            let n = stdin.read(&mut buf).await?;
            if n == 0 || tx.send(PtyFrame::Data(buf[..n].to_vec())).await.is_err() {
                break;
            }
        }
        Ok::<(), anyhow::Error>(())
    };
    let to_guest = async move {
        tokio::select! {
            r = writer_task => r,
            r = stdin_task => r,
            r = resize_task => r,
        }
    };
    let to_host = async move {
        let mut stdout = tokio::io::stdout();
        tokio::io::copy(&mut reader, &mut stdout).await?;
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {
        result = to_guest => result?,
        result = to_host => result?,
    }
    Ok(())
}

/// Ctrl-] ends a serial session, as in telnet/virsh console.
const SERIAL_ESCAPE: u8 = 0x1d;

async fn run_serial_session(m: &VmManager, id: Uuid) -> Result<()> {
    run_stream_session(m.open_serial(id).await?, &format!("{id} serial console")).await
}

async fn run_stream_session(stream: tokio::net::UnixStream, what: &str) -> Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let interactive = std::io::stdin().is_terminal();
    if interactive {
        eprintln!("Connected to {what}. Escape: Ctrl-]\r");
    }
    let _raw = RawTerminal::enter()?;
    let (mut reader, mut writer) = stream.into_split();
    let to_guest = async move {
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 1024];
        loop {
            let n = stdin.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            if interactive && let Some(pos) = chunk.iter().position(|b| *b == SERIAL_ESCAPE) {
                writer.write_all(&chunk[..pos]).await?;
                break;
            }
            writer.write_all(chunk).await?;
        }
        Ok::<(), anyhow::Error>(())
    };
    let to_host = async move {
        let mut stdout = tokio::io::stdout();
        let mut buf = [0u8; 4096];
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            stdout.write_all(&buf[..n]).await?;
            stdout.flush().await?;
        }
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {
        result = to_guest => result?,
        result = to_host => result?,
    }
    Ok(())
}

/// [`run_serial_session`] over the daemon's `/v1/vms/{id}/serial` websocket.
fn diagnostics_request(
    pcap_seconds: u32,
    pcap_filter: String,
    memory_dump: bool,
    no_redact: bool,
    log_lines: Option<usize>,
) -> fluxvm_core::model::DiagnosticsRequest {
    fluxvm_core::model::DiagnosticsRequest {
        pcap_seconds,
        pcap_filter,
        memory_dump,
        redact: !no_redact,
        log_lines,
    }
}

/// The config file (or defaults) with `--listen` / `--state-dir` (or `FLUXVM_LISTEN` / `FLUXVM_STATE_DIR`) applied.
fn load_cfg(cli: &Cli) -> Result<Config> {
    let config = default_config::effective(cli.config.as_deref());
    let mut cfg = Config::load(config.as_deref())?;
    if let Some(l) = cli.listen.as_deref() {
        let l = l.trim();
        anyhow::ensure!(
            !l.is_empty(),
            "--listen is empty; give host:port, for example 127.0.0.1:7789"
        );
        cfg.listen = l.to_owned();
    }
    if let Some(d) = &cli.state_dir {
        cfg.state_dir = d.clone();
    }
    Ok(cfg)
}

async fn run_remote_serial(r: &remote::Remote, id: Uuid) -> Result<()> {
    run_remote_stream(
        r,
        &format!("/v1/vms/{id}/serial"),
        &format!("{id} serial console"),
    )
    .await
}

async fn run_remote_stream(r: &remote::Remote, path: &str, what: &str) -> Result<()> {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;
    let ws = r.websocket(path).await?;
    let interactive = std::io::stdin().is_terminal();
    if interactive {
        eprintln!("Connected to {what}. Escape: Ctrl-]\r");
    }
    let _raw = RawTerminal::enter()?;
    let (mut tx, mut rx) = ws.split();
    let to_guest = async move {
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 1024];
        loop {
            let n = stdin.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            let chunk = &buf[..n];
            let (data, done) = match chunk.iter().position(|b| *b == SERIAL_ESCAPE) {
                Some(pos) if interactive => (&chunk[..pos], true),
                _ => (chunk, false),
            };
            if !data.is_empty() {
                tx.send(Message::Binary(data.to_vec().into())).await?;
            }
            if done {
                break;
            }
        }
        let _ = tx.send(Message::Close(None)).await;
        Ok::<(), anyhow::Error>(())
    };
    let to_host = async move {
        let mut stdout = tokio::io::stdout();
        while let Some(msg) = rx.next().await {
            match msg? {
                Message::Binary(b) => stdout.write_all(&b).await?,
                Message::Text(t) => stdout.write_all(t.as_bytes()).await?,
                Message::Close(_) => break,
                _ => continue,
            }
            stdout.flush().await?;
        }
        Ok::<(), anyhow::Error>(())
    };
    tokio::select! {
        result = to_guest => result?,
        result = to_host => result?,
    }
    Ok(())
}

/// `(cols, rows)` of the controlling terminal, if stdout is a TTY.
fn terminal_size() -> Option<(u16, u16)> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) };
    (rc == 0 && ws.ws_col > 0 && ws.ws_row > 0).then_some((ws.ws_col, ws.ws_row))
}

/// Puts stdin into termios raw mode while held; restores on drop.
struct RawTerminal {
    fd: i32,
    original: libc::termios,
}

impl RawTerminal {
    fn enter() -> Result<Self> {
        if !std::io::stdin().is_terminal() {
            // Non-interactive pipe: leave cooked mode alone.
            return Ok(Self {
                fd: -1,
                original: unsafe { std::mem::zeroed() },
            });
        }
        let fd = libc::STDIN_FILENO;
        let mut original = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::tcgetattr(fd, &mut original) };
        if rc != 0 {
            anyhow::bail!("tcgetattr failed: {}", std::io::Error::last_os_error());
        }
        let mut raw = original;
        unsafe { libc::cfmakeraw(&mut raw) };
        let rc = unsafe { libc::tcsetattr(fd, libc::TCSANOW, &raw) };
        if rc != 0 {
            anyhow::bail!("tcsetattr failed: {}", std::io::Error::last_os_error());
        }
        Ok(Self { fd, original })
    }
}

impl Drop for RawTerminal {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.original);
            }
        }
    }
}

/// Tail `path` like the REST `/v1/vms/{id}/logs` handler: print the last
/// `lines` lines, then optionally follow new ones.
async fn tail_vm_log(path: &Path, lines: usize, follow: bool) -> Result<()> {
    use std::collections::VecDeque;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("opening VM log {}", path.display()))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut tail: VecDeque<String> = VecDeque::with_capacity(lines);
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => break,
            Ok(_) => {
                if tail.len() == lines {
                    tail.pop_front();
                }
                tail.push_back(std::mem::take(&mut line));
            }
            Err(e) => return Err(e).context("reading VM log"),
        }
    }
    let mut stdout = tokio::io::stdout();
    for l in &tail {
        stdout.write_all(l.as_bytes()).await?;
    }
    stdout.flush().await?;
    if !follow {
        return Ok(());
    }
    loop {
        line.clear();
        match reader.read_line(&mut line).await {
            Ok(0) => tokio::time::sleep(std::time::Duration::from_millis(300)).await,
            Ok(_) => {
                stdout.write_all(line.as_bytes()).await?;
                stdout.flush().await?;
            }
            Err(e) => return Err(e).context("following VM log"),
        }
    }
}

/// Parses `migrate start --mode`, matching `MigrationMode`'s own
/// `#[serde(rename_all = "kebab-case")]` spelling ("pre-copy"/"post-copy")
/// exactly rather than inventing a separate CLI vocabulary for the same two
/// values the wire format already uses.
fn parse_migration_mode(s: &str) -> Result<MigrationMode> {
    match s {
        "pre-copy" => Ok(MigrationMode::PreCopy),
        "post-copy" => Ok(MigrationMode::PostCopy),
        other => anyhow::bail!(
            "unknown migration mode {other:?}, expected \"pre-copy\" or \"post-copy\""
        ),
    }
}

/// Parses `fleet create --node-selector key=value`. Splits on the FIRST
/// `=` only, so a value containing `=` (unusual, but not invalid) still
/// round-trips. Same shape as `fluxvm-agent node --label`'s own parser —
/// duplicated rather than shared, since the two live in different binary
/// crates and this is a two-line function.
fn parse_label(s: &str) -> Result<(String, String)> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_string(), v.to_string())),
        _ => anyhow::bail!("expected key=value, got '{s}'"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BulkOp {
    Start,
    Stop,
    Restart,
    Delete,
}

impl BulkOp {
    async fn apply(
        self,
        m: &Arc<VmManager>,
        id: Uuid,
    ) -> Result<Option<fluxvm_core::model::VmRecord>> {
        Ok(match self {
            BulkOp::Start => Some(m.start(id).await?),
            BulkOp::Stop => Some(m.stop(id).await?),
            BulkOp::Restart => Some(m.restart(id).await?),
            BulkOp::Delete => {
                m.delete(id).await?;
                None
            }
        })
    }
}

/// Single id keeps the legacy output (the VM record); `-l` prints one
/// result per matched VM and fails if any of them failed.
async fn run_bulk(m: &Arc<VmManager>, target: Target, op: BulkOp) -> Result<()> {
    if let Some(id) = target.id {
        if let Some(vm) = op.apply(m, id).await? {
            println!("{}", output::json_pretty(&vm)?);
        }
        return Ok(());
    }
    let sel = target
        .selector
        .as_deref()
        .context("pass a VM id or -l <selector>")?;
    let selector = fluxvm_core::model::LabelSelector::parse(sel)?;
    let matched: Vec<_> = m
        .list()
        .await
        .into_iter()
        .filter(|vm| selector.matches(&vm.labels))
        .collect();
    if op == BulkOp::Delete && !target.yes {
        let names: Vec<_> = matched.iter().map(|v| v.name.as_str()).collect();
        anyhow::bail!(
            "refusing to delete {} VM(s) matching {sel:?} without --yes: {}",
            matched.len(),
            names.join(", ")
        );
    }
    let mut results = Vec::new();
    let mut failed = 0usize;
    for vm in matched {
        match op.apply(m, vm.id).await {
            Ok(rec) => results.push(serde_json::json!({
                "id": vm.id, "name": vm.name, "ok": true,
                "status": rec.map(|r| r.status),
            })),
            Err(e) => {
                failed += 1;
                results.push(serde_json::json!({
                    "id": vm.id, "name": vm.name, "ok": false, "error": format!("{e:#}"),
                }));
            }
        }
    }
    println!("{}", output::json_pretty(&results)?);
    if failed > 0 {
        anyhow::bail!("{op:?} failed for {failed} VM(s)");
    }
    Ok(())
}

/// Parses `label` edits: `key=value` sets, `key-` removes.
fn parse_label_edit(s: &str) -> Result<(String, Option<String>)> {
    if let Some((k, v)) = s.split_once('=') {
        if k.is_empty() {
            anyhow::bail!("expected key=value or key-, got '{s}'");
        }
        return Ok((k.to_string(), Some(v.to_string())));
    }
    match s.strip_suffix('-') {
        Some(k) if !k.is_empty() => Ok((k.to_string(), None)),
        _ => anyhow::bail!("expected key=value or key-, got '{s}'"),
    }
}

/// Poll until `id` reaches `state` (or the guest agent answers, for `agent`).
async fn wait_for_vm(m: &VmManager, id: Uuid, state: &str, timeout: u64) -> Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
    loop {
        let vm = m.get(id).await?;
        let status = serde_json::to_value(vm.status)?
            .as_str()
            .unwrap_or_default()
            .to_string();
        let reached = if state == "agent" {
            status == "running" && m.agent_ping(id).await.is_ok()
        } else if state == "ip" {
            status == "running" && run::ssh_address(&serde_json::to_value(&vm)?).is_some()
        } else {
            status == state
        };
        if reached {
            println!(
                "{}",
                serde_json::json!({"id": id, "reached": state, "status": status})
            );
            return Ok(());
        }
        if state != "failed" && status == "failed" {
            anyhow::bail!(
                "VM {id} failed while waiting for {state}: {}",
                vm.error.unwrap_or_default()
            );
        }
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("timed out after {timeout}s waiting for {state} (status={status})");
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

fn run_context(command: ContextCommand, format: output::OutputFormat) -> Result<()> {
    let mut c = contexts::Contexts::load()?;
    match command {
        ContextCommand::List => {
            return output::print_list(format, &c.summary(), output::CONTEXT_COLUMNS);
        }
        ContextCommand::Current => {
            println!("{}", c.current.as_deref().unwrap_or(remote::LOCAL_CONTEXT));
            return Ok(());
        }
        ContextCommand::Add {
            name,
            server,
            token,
            token_keychain,
        } => {
            if name == remote::LOCAL_CONTEXT {
                anyhow::bail!("'{name}' is reserved for local mode");
            }
            if c.contexts.contains_key(&name) {
                eprintln!("replacing the existing context {name:?}");
            }
            c.add(
                &name,
                contexts::Endpoint {
                    server,
                    token,
                    token_keychain,
                },
            )?
        }
        ContextCommand::Use { name } => c.use_context(&name)?,
        ContextCommand::Unset => c.current = None,
        ContextCommand::Delete { name } => c.remove(&name)?,
    }
    c.save()?;
    println!(
        "{}",
        serde_json::json!({"ok": true, "current": c.current, "path": contexts::path()})
    );
    Ok(())
}

/// `--server` dispatch for the core VM verbs; everything else needs a local host.
fn load_stack_file(file: &Path) -> Result<(stack::StackFile, PathBuf)> {
    let text = std::fs::read_to_string(file)
        .with_context(|| format!("reading {} (use -f to name the stack file)", file.display()))?;
    let dir = file
        .canonicalize()?
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Ok((stack::parse(&text)?, dir))
}

fn import_compose(file: &Path, name: Option<&str>, output: Option<&Path>) -> Result<()> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    let name = match name {
        Some(n) => n.to_owned(),
        None => {
            let declared = serde_yaml::from_str::<serde_yaml::Value>(&text)
                .ok()
                .and_then(|d| d.get("name")?.as_str().map(str::to_owned));
            let dir = file.canonicalize()?;
            let dir = dir.parent().and_then(Path::file_name).map(|d| {
                d.to_string_lossy()
                    .to_ascii_lowercase()
                    .replace(['_', '.', ' '], "-")
            });
            declared.or(dir).context("name the stack with --name")?
        }
    };
    let c = compose::convert(&text, &name)?;
    for w in &c.warnings {
        eprintln!("warning: {w}");
    }
    match output {
        None => print!("{}", c.toml),
        Some(path) => {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .with_context(|| format!("creating {}", path.display()))?
                .write_all(c.toml.as_bytes())?;
            eprintln!(
                "wrote {}; review it, then `fluxctl up -f {}`",
                path.display(),
                path.display()
            );
        }
    }
    Ok(())
}

/// The stack file when it exists; with `--stack NAME` a missing file is fine.
/// `up|down|ps --fleet`: the stack's node is found (or, for `up`, chosen) through the registry, then driven over its
/// own REST API like `--server`.
async fn run_stack_on_fleet(
    central: &str,
    fleet_token: Option<String>,
    node_token: Option<String>,
    command: Command,
) -> Result<()> {
    let ft = fleet_token.as_deref();
    let node_api = |n: &stack_fleet::Node| remote::Remote::new(&n.url, node_token.clone());
    match command {
        Command::Up {
            file,
            services,
            node,
            node_selector,
            ..
        } => {
            let (f, dir) = load_stack_file(&file)?;
            let only = (!services.is_empty()).then_some(services.as_slice());
            let n =
                stack_fleet::place(central, ft, &f, only, node.as_deref(), &node_selector).await?;
            eprintln!("stack {} on node {} ({})", f.name, n.name, n.url);
            stack::up(&node_api(&n), &f, &dir, only).await
        }
        Command::Down {
            file,
            stack: name,
            keep,
            ..
        } => {
            let f = stack_for(&file, name.as_deref())?;
            let name =
                name.unwrap_or_else(|| f.as_ref().map(|f| f.name.clone()).unwrap_or_default());
            let (nodes, holding, unknown) = stack_fleet::locate(central, ft, &name).await?;
            for n in nodes.iter().filter(|n| holding.contains(&n.name)) {
                eprintln!("node {}:", n.name);
                stack::down(&node_api(n), &name, f.as_ref(), keep).await?;
            }
            if !unknown.is_empty() {
                anyhow::bail!(
                    "could not check {} for VMs of {name}",
                    unknown.into_iter().collect::<Vec<_>>().join(", ")
                );
            }
            Ok(())
        }
        Command::Ps {
            file, stack: name, ..
        } => {
            let f = stack_for(&file, name.as_deref())?;
            let name =
                name.unwrap_or_else(|| f.as_ref().map(|f| f.name.clone()).unwrap_or_default());
            let (nodes, holding, unknown) = stack_fleet::locate(central, ft, &name).await?;
            for n in nodes.iter().filter(|n| holding.contains(&n.name)) {
                for [svc, vm, status, ip] in stack::ps(&node_api(n), &name).await? {
                    println!("{svc:<16} {vm:<28} {status:<10} {ip:<16} {}", n.name);
                }
            }
            for n in unknown {
                eprintln!("warning: could not list the VMs on node {n}");
            }
            Ok(())
        }
        _ => unreachable!("only stack commands take --fleet"),
    }
}

fn stack_for(file: &Path, name: Option<&str>) -> Result<Option<stack::StackFile>> {
    match load_stack_file(file) {
        Ok((f, _)) => Ok(Some(f)),
        Err(_) if name.is_some() => Ok(None),
        Err(e) => Err(e),
    }
}

async fn run_remote(
    r: &remote::Remote,
    command: Command,
    format: output::OutputFormat,
    state_dir: Option<PathBuf>,
) -> Result<()> {
    use reqwest::Method;
    use serde_json::json;
    // A daemon on this machine keeps its SSH key where this one can read it.
    let daemon_keys = |vm: &serde_json::Value| {
        state_dir
            .as_deref()
            .filter(|_| ssh_cwd::require_local_server(r.base()).is_ok())
            .map(|dir| run::daemon_key_identities(vm, dir))
            .unwrap_or_default()
    };
    let pretty = |v: &serde_json::Value| -> Result<()> {
        println!("{}", output::json_pretty(v)?);
        Ok(())
    };
    let bulk = |target: Target, op: &'static str| async move {
        if let Some(id) = target.id {
            return pretty(&r.vm_op(id, op).await?);
        }
        let sel = target.selector.context("pass a VM id or -l <selector>")?;
        let matched = r.list_vms(Some(&sel)).await?;
        if op == "delete" && !target.yes {
            let names: Vec<_> = matched
                .iter()
                .filter_map(|v| v.get("name").and_then(|n| n.as_str()))
                .collect();
            anyhow::bail!(
                "refusing to delete {} VM(s) matching {sel:?} without --yes: {}",
                matched.len(),
                names.join(", ")
            );
        }
        let mut results = Vec::new();
        let mut failed = 0usize;
        for vm in matched {
            let (Some(id), name) = (
                vm.get("id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<Uuid>().ok()),
                vm.get("name").cloned().unwrap_or_default(),
            ) else {
                continue;
            };
            match r.vm_op(id, op).await {
                Ok(rec) => results.push(json!({
                    "id": id, "name": name, "ok": true, "status": rec.get("status"),
                })),
                Err(e) => {
                    failed += 1;
                    results.push(
                        json!({"id": id, "name": name, "ok": false, "error": format!("{e:#}")}),
                    );
                }
            }
        }
        pretty(&serde_json::Value::Array(results))?;
        if failed > 0 {
            anyhow::bail!("{op} failed for {failed} VM(s)");
        }
        Ok(())
    };
    match command {
        Command::List { selector, all } => output::print_list(
            format,
            &r.list_vms_all(selector.as_deref(), all).await?,
            output::VM_COLUMNS,
        )?,
        Command::Get { id } | Command::Status { id: Some(id), .. } => {
            pretty(&r.call(Method::GET, &format!("/v1/vms/{id}"), None).await?)?
        }
        Command::Protect(a) => protect_cmd::run_protect(r, &a).await?,
        Command::Unprotect(a) => protect_cmd::run_unprotect(r, &a).await?,
        Command::Df(a) => df_cmd::run(r, &a).await?,
        Command::Prune(a) => prune_cmd::run(r, &a).await?,
        Command::Top(a) => top_cmd::run(r, &a).await?,
        Command::Netobs { command } => netobs::run(r, command).await?,
        Command::Guest { command } => guest_cmd::run(r, command).await?,
        Command::Agent { command } => agent_session::run(r, command).await?,
        Command::Vznet {
            command: VznetCommand::Ls { json },
        } => print_vznets(
            &r.call(Method::GET, "/v1/vznets", None).await?["items"],
            json,
        )?,
        Command::Start { target } => bulk(target, "start").await?,
        Command::Stop { target } => bulk(target, "stop").await?,
        Command::Restart { target } => bulk(target, "restart").await?,
        Command::Delete { target } => bulk(target, "delete").await?,
        Command::Pause { id } => pretty(&r.vm_op(id, "pause").await?)?,
        Command::Resume { id } => pretty(&r.vm_op(id, "resume").await?)?,
        Command::Hibernate { id } => pretty(&r.vm_op(id, "hibernate").await?)?,
        Command::Guard { args } => match guard_cmd::parse_remote(&args)? {
            guard_cmd::Remote::Status(id) => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/guard"), None)
                    .await?,
            )?,
        },
        Command::Incident {
            id,
            pcap_seconds,
            pcap_filter,
            memory_dump,
            no_redact,
            log_lines,
            output,
        } => {
            let req =
                diagnostics_request(pcap_seconds, pcap_filter, memory_dump, no_redact, log_lines);
            let started = r
                .call(
                    Method::POST,
                    &format!("/v1/vms/{id}/diagnostics"),
                    Some(serde_json::to_value(&req)?),
                )
                .await?;
            let token = started["token"].as_str().unwrap_or_default().to_string();
            let job = loop {
                let job = r
                    .call(
                        Method::GET,
                        &format!("/v1/vms/{id}/diagnostics/{token}"),
                        None,
                    )
                    .await?;
                if job["state"] != "running" {
                    break job;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            };
            pretty(&job)?;
            if job["state"] != "done" {
                anyhow::bail!("diagnostics bundle {token} {}", job["state"]);
            }
            if let Some(out) = output {
                let (status, body) = r
                    .get_raw(&format!("/v1/vms/{id}/diagnostics/{token}/bundle"))
                    .await?;
                if !status.is_success() {
                    anyhow::bail!(
                        "bundle download: {status}: {}",
                        String::from_utf8_lossy(&body)
                    );
                }
                std::fs::write(&out, &body)?;
                eprintln!("wrote {} bytes to {}", body.len(), out.display());
            }
        }
        Command::Label { id, labels } => {
            let labels: serde_json::Map<String, serde_json::Value> =
                labels.into_iter().map(|(k, v)| (k, json!(v))).collect();
            pretty(
                &r.call(
                    Method::PATCH,
                    &format!("/v1/vms/{id}"),
                    Some(json!({"labels": labels})),
                )
                .await?,
            )?
        }
        Command::RenameVm { id, new_name } => pretty(
            &r.call(
                Method::PATCH,
                &format!("/v1/vms/{id}"),
                Some(json!({"name": new_name})),
            )
            .await?,
        )?,
        Command::CloneVm { id, new_name } => {
            remote_name_is_free(&r, &new_name).await?;
            pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/clone"),
                    Some(json!({"name": new_name})),
                )
                .await?,
            )?
        }
        Command::ImportImage {
            source,
            name,
            no_repair,
            remove_vmware_tools,
        } => pretty(
            &r.call(
                Method::POST,
                "/v1/images/import",
                Some(json!({
                    "source": source,
                    "name": name,
                    "repair": !no_repair,
                    "remove_vmware_tools": remove_vmware_tools,
                })),
            )
            .await?,
        )?,
        Command::ForkVm(ForkArgs {
            id,
            count,
            prefix,
            identity,
            network,
            parallel,
            ready,
            ready_timeout,
            hooks,
        }) => {
            let mut body = json!({"count": count});
            if let Some(p) = prefix {
                body["namePrefix"] = json!(p);
            }
            if let Some(i) = identity {
                body["identity"] = json!(i);
            }
            if let Some(n) = network {
                body["network"] = json!(n);
            }
            if let Some(p) = parallel {
                body["parallelism"] = json!(p);
            }
            if let Some(r) = ready {
                body["ready"] = parse_fork_ready(&r)?;
            }
            if let Some(t) = ready_timeout {
                body["ready_timeout_seconds"] = json!(t);
            }
            if !hooks.is_empty() {
                body["hooks"] = json!(
                    hooks
                        .iter()
                        .map(|h| h.split_whitespace().collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                );
            }
            pretty(
                &r.call(Method::POST, &format!("/v1/vms/{id}/fork"), Some(body))
                    .await?,
            )?
        }
        Command::Snapshot { id, tag } => pretty(
            &r.call(
                Method::POST,
                &format!("/v1/vms/{id}/snapshot"),
                Some(json!({"tag": tag})),
            )
            .await?,
        )?,
        Command::SnapshotList { id } => {
            let v = r
                .call(Method::GET, &format!("/v1/vms/{id}/snapshots"), None)
                .await?;
            output::print_list(format, &v["items"], output::SNAPSHOT_COLUMNS)?
        }
        Command::SnapshotDelete { id, tag } => {
            r.call(
                Method::DELETE,
                &format!("/v1/vms/{id}/snapshots/{tag}"),
                None,
            )
            .await?;
            println!("{}", json!({"ok": true, "deleted": tag}));
        }
        Command::Backup {
            id,
            dest,
            name,
            compress,
            all_disks,
            quiesce,
        } => {
            if dest.is_some() {
                anyhow::bail!(
                    "--dest is local-only; remote backups land in the server's state_dir/backups"
                );
            }
            pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/backup"),
                    Some(
                        json!({"name": name, "compress": compress, "all_disks": all_disks, "quiesce": quiesce}),
                    ),
                )
                .await?,
            )?
        }
        Command::Backups => pretty(&r.call(Method::GET, "/v1/backups", None).await?)?,
        Command::BackupDelete { name } => {
            r.call(Method::DELETE, &format!("/v1/backups/{name}"), None)
                .await?;
            println!("{}", json!({"ok": true, "deleted": name}));
        }
        Command::RestoreBackup { id, name } => pretty(
            &r.call(
                Method::POST,
                &format!("/v1/vms/{id}/restore-backup"),
                Some(json!({"name": name})),
            )
            .await?,
        )?,
        Command::Mac { command } => mac_cmd::run_daemon(r, command).await?,
        Command::Share(a) => share_cmd::run(r, &a).await?,
        Command::MacosPool { command } => match command {
            MacosPoolCommand::List => pretty(&r.call(Method::GET, "/v1/macos-pool", None).await?)?,
            MacosPoolCommand::Status => {
                pretty(&r.call(Method::GET, "/v1/macos-pool/status", None).await?)?
            }
            MacosPoolCommand::Enroll { id } => pretty(
                &r.call(Method::POST, &format!("/v1/macos-pool/{id}/enroll"), None)
                    .await?,
            )?,
            MacosPoolCommand::Checkout => pretty(
                &r.call(Method::POST, "/v1/macos-pool/checkout", None)
                    .await?,
            )?,
            MacosPoolCommand::Return { id } => pretty(
                &r.call(Method::POST, &format!("/v1/macos-pool/{id}/return"), None)
                    .await?,
            )?,
        },
        Command::Disk { command } => match command {
            DiskCommand::List { id } => {
                let v = r
                    .call(Method::GET, &format!("/v1/vms/{id}/disks"), None)
                    .await?;
                output::print_list(format, &v["items"], output::DISK_COLUMNS)?
            }
            DiskCommand::Attach {
                id,
                name,
                size_gib,
                path,
                backing,
                kind,
                url,
                read_only,
                caching,
                sync,
                controller,
                usb_bus,
                bus,
                aio,
                cache,
                iothread,
                queues,
                from_vm,
                from_disk,
            } => {
                let mut body = json!({"name": name, "size_gib": size_gib, "path": path, "backing": backing,
                        "from_vm": from_vm, "from_disk": from_disk});
                let io = json!({"bus": bus, "aio": aio, "cache": cache,
                    "iothread": iothread.then_some(true), "queues": queues});
                let io: serde_json::Map<_, _> = io
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if !io.is_empty() {
                    body["io"] = serde_json::Value::Object(io);
                }
                let vz = json!({"kind": kind, "url": url, "read_only": read_only.then_some(true),
                    "caching": caching, "sync": sync, "controller": controller,
                    "usb_bus": usb_bus});
                for (k, v) in vz.as_object().into_iter().flatten() {
                    if !v.is_null() {
                        body[k] = v.clone();
                    }
                }
                pretty(
                    &r.call(Method::POST, &format!("/v1/vms/{id}/disks"), Some(body))
                        .await?,
                )?
            }
            DiskCommand::Resize { id, name, size_gib } => pretty(
                &r.call(
                    Method::PATCH,
                    &format!("/v1/vms/{id}/disks/{name}"),
                    Some(json!({"size_gib": size_gib})),
                )
                .await?,
            )?,
            DiskCommand::Detach { id, name } => {
                r.call(Method::DELETE, &format!("/v1/vms/{id}/disks/{name}"), None)
                    .await?;
                println!("{}", json!({"ok": true, "detached": name}));
            }
            DiskCommand::Throttle {
                id,
                name,
                iops_total,
                iops_read,
                iops_write,
                bps_total,
                bps_read,
                bps_write,
                iops_total_max,
                bps_total_max,
                burst_seconds,
            } => {
                let throttle = disk_throttle(
                    iops_total,
                    iops_read,
                    iops_write,
                    bps_total,
                    bps_read,
                    bps_write,
                    iops_total_max,
                    bps_total_max,
                    burst_seconds,
                );
                pretty(
                    &r.call(
                        Method::PUT,
                        &format!("/v1/vms/{id}/disks/{name}/throttle"),
                        Some(json!({"throttle": throttle})),
                    )
                    .await?,
                )?
            }
        },
        Command::Events(args) => {
            events_cmd::run(args, events_cmd::Where::Remote(r), format).await?
        }
        Command::Alerts(args) => {
            let code = alerts_cmd::run(args, alerts_cmd::Where::Server(r)).await;
            if code != 0 {
                std::process::exit(code);
            }
        }
        Command::Serial { id } => run_remote_serial(r, id).await?,
        Command::PortConnect { id, name } => {
            run_remote_stream(
                r,
                &format!("/v1/vms/{id}/ports/{name}"),
                &format!("{id} port {name}"),
            )
            .await?
        }
        Command::Create(args) => {
            let body = create::create_body(&args)?;
            if let Some(name) = body["name"].as_str()
                && !args.allow_duplicate_name
            {
                remote_name_is_free(&r, name).await?;
            }
            let path = match args.allow_duplicate_name {
                true => "/v1/vms?unique_name=false",
                false => "/v1/vms",
            };
            pretty(&r.call(Method::POST, path, Some(body)).await?)?
        }
        Command::Branch { command } => match command {
            BranchCommand::Create { vm, name, labels } => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{vm}/branches"),
                    Some(json!({"name": name, "labels": parse_labels(&labels)?})),
                )
                .await?,
            )?,
            BranchCommand::List { vm } => {
                let path = match vm {
                    Some(v) => format!("/v1/vms/{v}/branches"),
                    None => "/v1/branches".to_string(),
                };
                pretty(&r.call(Method::GET, &path, None).await?)?
            }
            BranchCommand::Show { id } => {
                let id = remote_branch(r, &id).await?;
                pretty(
                    &r.call(Method::GET, &format!("/v1/branches/{id}"), None)
                        .await?,
                )?
            }
            BranchCommand::Delete { id } => {
                let id = remote_branch(r, &id).await?;
                r.call(Method::DELETE, &format!("/v1/branches/{id}"), None)
                    .await?;
                println!("deleted {id}");
            }
            BranchCommand::Diff { a, b } => {
                let a = remote_branch(r, &a).await?;
                let b = remote_branch(r, &b).await?;
                pretty(
                    &r.call(Method::GET, &format!("/v1/branches/{a}/diff/{b}"), None)
                        .await?,
                )?
            }
            BranchCommand::Export { id, path } => {
                let id = remote_branch(r, &id).await?;
                pretty(
                    &r.call(
                        Method::POST,
                        &format!("/v1/branches/{id}/export"),
                        Some(json!({"path": path})),
                    )
                    .await?,
                )?
            }
            BranchCommand::Import { path, name } => pretty(
                &r.call(
                    Method::POST,
                    "/v1/branches/import",
                    Some(json!({"path": path, "name": name})),
                )
                .await?,
            )?,
            BranchCommand::Prune {
                keep_last,
                older_than,
                source,
                name_prefix,
                yes,
            } => pretty(
                &r.call(
                    Method::POST,
                    "/v1/branches/prune",
                    Some(json!({
                        "keep_last": keep_last,
                        "older_than_secs": older_than,
                        "source_vm": source,
                        "name_prefix": name_prefix,
                        "dry_run": !yes,
                    })),
                )
                .await?,
            )?,
            BranchCommand::Start {
                id,
                count,
                prefix,
                identity,
                network,
                parallel,
                ready,
                ready_timeout,
                hooks,
            } => {
                let id = remote_branch(r, &id).await?;
                pretty(
                    &r.call(
                        Method::POST,
                        &format!("/v1/branches/{id}/start"),
                        Some(fork_body(
                            count,
                            prefix,
                            identity,
                            network,
                            parallel,
                            ready,
                            ready_timeout,
                            &hooks,
                        )?),
                    )
                    .await?,
                )?
            }
        },
        Command::VmTemplate { command } => match command {
            TemplateCommand::List => {
                let v = r.call(Method::GET, "/v1/vm-templates", None).await?;
                output::print_list(format, &v["items"], output::TEMPLATE_COLUMNS)?
            }
            TemplateCommand::Show { name } => pretty(
                &r.call(Method::GET, &format!("/v1/vm-templates/{name}"), None)
                    .await?,
            )?,
            TemplateCommand::Save {
                name,
                spec,
                from_vm,
                description,
                replace,
            } => {
                let spec = match (spec, from_vm) {
                    (Some(p), _) => serde_json::from_slice(&std::fs::read(p)?)?,
                    (None, Some(id)) => {
                        r.call(Method::GET, &format!("/v1/vms/{id}"), None).await?["request"].take()
                    }
                    (None, None) => unreachable!("clap requires --spec or --from-vm"),
                };
                pretty(
                    &r.call(
                        Method::POST,
                        "/v1/vm-templates",
                        Some(json!({"name": name, "description": description, "spec": spec, "replace": replace})),
                    )
                    .await?,
                )?
            }
            TemplateCommand::Delete { name } => {
                r.call(Method::DELETE, &format!("/v1/vm-templates/{name}"), None)
                    .await?;
                println!("{}", json!({"ok": true, "deleted": name}));
            }
            TemplateCommand::Create {
                template,
                vm_name,
                labels,
            } => {
                remote_name_is_free(&r, &vm_name).await?;
                let labels: serde_json::Map<String, serde_json::Value> =
                    labels.into_iter().map(|(k, v)| (k, json!(v))).collect();
                pretty(
                    &r.call(
                        Method::POST,
                        &format!("/v1/vm-templates/{template}/instantiate"),
                        Some(json!({"name": vm_name, "labels": labels})),
                    )
                    .await?,
                )?
            }
        },
        Command::Quota { .. } => pretty(&r.call(Method::GET, "/v1/quotas/me", None).await?)?,
        Command::Healthz => pretty(&r.call(Method::GET, "/healthz", None).await?)?,
        Command::Readyz => pretty(&r.call(Method::GET, "/readyz", None).await?)?,
        Command::Wait {
            id,
            for_state,
            timeout,
        } if for_state != "agent" => {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
            loop {
                let vm = r.call(Method::GET, &format!("/v1/vms/{id}"), None).await?;
                let status = vm["status"].as_str().unwrap_or_default().to_string();
                let reached = if for_state == "ip" {
                    status == "running" && run::ssh_address(&vm).is_some()
                } else {
                    status == for_state
                };
                if reached {
                    println!(
                        "{}",
                        json!({"id": id, "reached": for_state, "status": status})
                    );
                    return Ok(());
                }
                if status == "failed" {
                    anyhow::bail!(
                        "VM {id} failed while waiting for {for_state}: {}",
                        vm["error"]
                    );
                }
                if std::time::Instant::now() >= deadline {
                    anyhow::bail!(
                        "timed out after {timeout}s waiting for {for_state} (status={status})"
                    );
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
        Command::Vz { command } => match command {
            VzCommand::Doctor { .. } => {
                unreachable!("`vz doctor` runs locally before remote dispatch")
            }
            VzCommand::Host => pretty(&r.call(Method::GET, "/v1/host/apple", None).await?)?,
            VzCommand::Ipsw { download } => pretty(
                &r.call(
                    if download { Method::POST } else { Method::GET },
                    "/v1/host/apple/ipsw",
                    download.then(|| json!({})),
                )
                .await?,
            )?,
            VzCommand::SecureBoot { id } => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/vz/secure-boot"), None)
                    .await?,
            )?,
            VzCommand::Attestation {
                command: VzAttestationCommand::Verify { id, trusted_key },
            } => {
                let doc = r
                    .call(Method::GET, &format!("/v1/vms/{id}/vz/attestation"), None)
                    .await?;
                pretty(&vz_attestation_verify(&doc, trusted_key.as_deref())?)?
            }
            VzCommand::Network {
                id,
                mode: None,
                interface: _,
            } => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/vz/network"), None)
                    .await?,
            )?,
            VzCommand::Network {
                id,
                mode: Some(mode),
                interface,
            } => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/vz/network"),
                    Some(json!({"mode": mode, "interface": interface})),
                )
                .await?,
            )?,
            VzCommand::Recovery { id, state } => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/vz/recovery"),
                    Some(json!({"enabled": state == "on"})),
                )
                .await?,
            )?,
            VzCommand::Display {
                command:
                    VzDisplayCommand::Resize {
                        id,
                        width,
                        height,
                        display,
                        ppi,
                    },
            } => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/vz/display"),
                    Some(vz_display_body(width, height, display, ppi)),
                )
                .await?,
            )?,
            VzCommand::CustomVirtio { id, reset: true } => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/vz/custom-virtio/reset"),
                    Some(json!({})),
                )
                .await?,
            )?,
            VzCommand::CustomVirtio { id, reset: false } => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/vz/custom-virtio"), None)
                    .await?,
            )?,
            VzCommand::Usb {
                id,
                physical: true,
                attach: Some(registry_id),
            } => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/vz/usb/physical"),
                    Some(json!({"registry_id": registry_id})),
                )
                .await?,
            )?,
            VzCommand::Usb {
                id, physical: true, ..
            } => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/vz/usb/physical"), None)
                    .await?,
            )?,
            VzCommand::Usb { id, .. } => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/vz/usb"), None)
                    .await?,
            )?,
        },
        Command::Balloon { id, set_mib } => match set_mib {
            Some(mib) => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/balloon"),
                    Some(json!({"balloon_mib": mib})),
                )
                .await?,
            )?,
            None => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/balloon"), None)
                    .await?,
            )?,
        },
        Command::Screenshot {
            id,
            output,
            max_width,
        } => {
            let mut path = format!("/v1/vms/{id}/screenshot");
            if let Some(w) = max_width {
                path.push_str(&format!("?max_width={w}"));
            }
            let (status, body) = r.get_raw(&path).await?;
            if !status.is_success() {
                anyhow::bail!("screenshot: {status}: {}", String::from_utf8_lossy(&body));
            }
            std::fs::write(&output, &body)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("{}", output.display());
        }
        Command::Input { id, actions, text } => {
            let actions = input_actions(&actions, text)?;
            pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/input"),
                    Some(json!({"actions": actions})),
                )
                .await?,
            )?
        }
        Command::Signin { command } => match command {
            SigninCommand::Set { id, username } => {
                let password = read_secret("password: ")?;
                pretty(
                    &r.call(
                        Method::PUT,
                        &format!("/v1/vms/{id}/signin"),
                        Some(json!({"username": username, "password": password})),
                    )
                    .await?,
                )?
            }
            SigninCommand::Status { id } => pretty(
                &r.call(Method::GET, &format!("/v1/vms/{id}/signin"), None)
                    .await?,
            )?,
            SigninCommand::Clear { id } => pretty(
                &r.call(Method::DELETE, &format!("/v1/vms/{id}/signin"), None)
                    .await?,
            )?,
            SigninCommand::Type {
                id,
                mode,
                no_submit,
            } => pretty(
                &r.call(
                    Method::POST,
                    &format!("/v1/vms/{id}/signin"),
                    Some(json!({"mode": mode, "submit": !no_submit})),
                )
                .await?,
            )?,
        },
        Command::Memory { id } => pretty(
            &r.call(Method::GET, &format!("/v1/vms/{id}/memory"), None)
                .await?,
        )?,
        Command::Sandbox { command } => {
            let base = |id: Uuid| format!("/v1/sandboxes/{id}");
            match command {
                SandboxCommand::Speculate {
                    id,
                    timeout_seconds,
                    paths,
                    ttl_seconds,
                    command,
                } => {
                    let mut body = json!({
                        "command": agent_session::guest_command(&command),
                        "timeout_seconds": timeout_seconds,
                        "ttl_seconds": ttl_seconds,
                    });
                    if !paths.is_empty() {
                        body["paths"] = json!(paths);
                    }
                    pretty(
                        &r.call(Method::POST, &format!("{}/speculate", base(id)), Some(body))
                            .await?,
                    )?
                }
                SandboxCommand::Changesets { id } => pretty(
                    &r.call(Method::GET, &format!("{}/changesets", base(id)), None)
                        .await?,
                )?,
                SandboxCommand::Changeset { id, cs } => pretty(
                    &r.call(Method::GET, &format!("{}/changesets/{cs}", base(id)), None)
                        .await?,
                )?,
                SandboxCommand::Approve { id, cs } => pretty(
                    &r.call(
                        Method::POST,
                        &format!("{}/changesets/{cs}/approve", base(id)),
                        None,
                    )
                    .await?,
                )?,
                SandboxCommand::Reject { id, cs } => pretty(
                    &r.call(
                        Method::POST,
                        &format!("{}/changesets/{cs}/reject", base(id)),
                        None,
                    )
                    .await?,
                )?,
                SandboxCommand::Apply { id, cs } => pretty(
                    &r.call(
                        Method::POST,
                        &format!("{}/changesets/{cs}/apply", base(id)),
                        None,
                    )
                    .await?,
                )?,
                SandboxCommand::Warm { count } => pretty(
                    &r.call(
                        Method::POST,
                        "/v1/sandboxes/warm",
                        Some(json!({ "count": count })),
                    )
                    .await?,
                )?,
                SandboxCommand::Density => {
                    pretty(&r.call(Method::GET, "/v1/sandboxes/density", None).await?)?
                }
                SandboxCommand::Run(args) => {
                    let code = sandbox_run::run(sandbox_run::Target::Remote(r), &args).await?;
                    std::process::exit(code);
                }
                SandboxCommand::Logs { id, lines } => pretty(&serde_json::to_value(
                    sandbox_run::Target::Remote(r).logs(id, lines).await?,
                )?)?,
                SandboxCommand::Inspect { id, unit } => {
                    let v = r
                        .call(Method::GET, &format!("/v1/sandboxes/{id}/inspect"), None)
                        .await?;
                    if unit {
                        print!("{}", v["unit"].as_str().unwrap_or_default());
                    } else {
                        pretty(&v)?
                    }
                }
                SandboxCommand::Runtimes => {
                    pretty(&r.call(Method::GET, "/v1/sandbox/runtimes", None).await?)?
                }
                _ => anyhow::bail!(
                    "this sandbox command is not available with --server; supported: run, logs, \
                     inspect, runtimes, speculate, changesets, changeset, approve, reject, apply, warm, density"
                ),
            }
        }
        Command::PortForward(a) => {
            let id = a.vm_id()?;
            let vm = r.call(Method::GET, &format!("/v1/vms/{id}"), None).await?;
            port_forward::open(&a, &vm, format, &daemon_keys(&vm))?;
        }
        Command::Ssh {
            id,
            user,
            port,
            cwd,
            mut ssh_args,
        } => {
            if cwd {
                ssh_cwd::require_local_server(r.base())?;
            }
            let vm = r.call(Method::GET, &format!("/v1/vms/{id}"), None).await?;
            run::require_ssh_able(vm["status"].as_str().unwrap_or_default(), id)?;
            if cwd {
                ssh_args = ssh_cwd::ssh_args(&vm, &std::env::current_dir()?, &ssh_args)?;
            }
            let route = run::ssh_route(&vm)?.with_context(|| {
                format!("VM has no guest_ip yet; wait for it: fluxctl wait {id} --for ip")
            })?;
            let user = user.unwrap_or_else(|| run::login_user(&vm));
            let mut ssh_args = run::proxied_args(&route, ssh_args);
            ssh_args.splice(0..0, run::identity_args(&daemon_keys(&vm)));
            run::ssh_session(
                &route.address,
                &user,
                port,
                vm["backend"] == "vz",
                &ssh_args,
            )
            .await?;
        }
        Command::Up {
            file,
            services,
            fleet,
            setup,
            ..
        } => {
            if up_is_setup(&file, &services, &fleet) {
                anyhow::bail!(
                    "`fluxctl up` without a fluxvm.toml sets up the machine it runs on, so it does not use --server or a remote context. Next: run it on that machine (ssh to it), or put a fluxvm.toml here to bring up a stack on the server"
                );
            }
            setup.reject_for_stack()?;
            let (f, dir) = load_stack_file(&file)?;
            let only = (!services.is_empty()).then_some(services.as_slice());
            stack::up(r, &f, &dir, only).await?;
        }
        Command::Down {
            file,
            stack: name,
            keep,
            ..
        } => {
            let f = stack_for(&file, name.as_deref())?;
            let name =
                name.unwrap_or_else(|| f.as_ref().map(|f| f.name.clone()).unwrap_or_default());
            stack::down(r, &name, f.as_ref(), keep).await?;
        }
        Command::Ps {
            file, stack: name, ..
        } => {
            let f = stack_for(&file, name.as_deref())?;
            let name =
                name.unwrap_or_else(|| f.as_ref().map(|f| f.name.clone()).unwrap_or_default());
            for [svc, vm, status, ip] in stack::ps(r, &name).await? {
                println!("{svc:<16} {vm:<28} {status:<10} {ip}");
            }
        }
        Command::Docker { command } => docker_command(r, command).await?,
        Command::Kube { command } => kube_command(r, command).await?,
        Command::Run {
            image,
            name,
            cpus,
            memory_mib,
            ports,
            volumes,
            user,
            keep,
            no_warm,
            command,
        } => {
            let code = run::run(
                r,
                run::RunOptions {
                    image,
                    name,
                    cpus,
                    memory_mib,
                    ports,
                    volumes,
                    user,
                    keep,
                    no_warm,
                    command,
                },
            )
            .await?;
            std::process::exit(code);
        }
        _ => anyhow::bail!(
            "this command is not available with --server; supported: run, docker, ssh, port-forward, create, vm-template, list, get, \
             status <vm>, start, stop, restart, delete, pause, resume, label, rename-vm, clone-vm, fork-vm, branch, import-image, snapshot, \
             snapshot-list, snapshot-delete, backup, disk, events [-f], serial, quota, healthz, \
             readyz, wait (not --for agent)"
        ),
    }
    Ok(())
}

/// Parses `--cpuset-cpus`' set syntax (`"0-3"`, `"0,2,4"`, `"0-1,4-5"`) into
/// a sorted, deduplicated list of CPU ids — the same notation
/// `fluxvm_cgroup::cpuset` reads `cpuset.cpus`/`cpuset.cpus.effective` back
/// as (see `parse_set`/`format_set` there), so a value copied straight out
/// of `fluxctl resources`'s own prior output, or read directly from
/// `cpuset.cpus`, round-trips. Deliberately its own, independent parser
/// rather than importing that one: this one additionally rejects an empty
/// spec (ambiguous here — the flag is `Option<String>`, so "clear the
/// pinning" is already expressed by simply omitting the flag, not by
/// passing an empty string) and a reversed range like `"5-2"` (silently
/// empty under plain `start..=end`, which would apply an empty cpuset
/// instead of erroring the way a typo like this should).
fn parse_cpuset_spec(s: &str) -> Result<Vec<u32>> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        anyhow::bail!(
            "--cpuset-cpus was empty; omit the flag entirely to leave cpuset pinning untouched"
        );
    }
    let mut ids = Vec::new();
    for part in trimmed.split(',') {
        let part = part.trim();
        if part.is_empty() {
            anyhow::bail!("--cpuset-cpus {trimmed:?} has an empty entry between commas");
        }
        match part.split_once('-') {
            Some((start_str, end_str)) => {
                let start: u32 = start_str.trim().parse().with_context(|| {
                    format!("--cpuset-cpus {trimmed:?}: invalid range start {start_str:?}")
                })?;
                let end: u32 = end_str.trim().parse().with_context(|| {
                    format!("--cpuset-cpus {trimmed:?}: invalid range end {end_str:?}")
                })?;
                if start > end {
                    anyhow::bail!("--cpuset-cpus {trimmed:?}: range {start}-{end} has start > end");
                }
                ids.extend(start..=end);
            }
            None => {
                let id: u32 = part.parse().with_context(|| {
                    format!("--cpuset-cpus {trimmed:?}: invalid cpu id {part:?}")
                })?;
                ids.push(id);
            }
        }
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// Reads a local file for `copy-to`, rejecting anything already too big for
/// the guest agent's own file-transfer cap before spending a base64 encode
/// and a vsock round trip on content the agent would just reject anyway —
/// see `fluxvm_guest_protocol::MAX_FILE_TRANSFER_BYTES` and
/// `fluxvm-guest-agent`'s own `put_file`, which enforces the same limit
/// guest-side on the decoded bytes.
fn read_local_file_for_copy_to(path: &Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() > fluxvm_guest_protocol::MAX_FILE_TRANSFER_BYTES {
        anyhow::bail!(
            "{} is {} bytes, exceeds the guest agent's {}-byte file-transfer limit",
            path.display(),
            bytes.len(),
            fluxvm_guest_protocol::MAX_FILE_TRANSFER_BYTES,
        );
    }
    Ok(bytes)
}

/// Writes a `copy-from` response's content to `local`, restoring the same
/// Unix permission bits the guest reported the file had — so a copied-out
/// script, key, or config keeps behaving the way its mode implies instead of
/// silently landing at this process's umask default. Returns the number of
/// bytes written.
#[cfg(unix)]
fn write_copy_from_response(local: &Path, content_base64: &str, mode: u32) -> Result<usize> {
    use std::os::unix::fs::PermissionsExt;
    let bytes = B64
        .decode(content_base64)
        .context("decoding file content from guest agent")?;
    std::fs::write(local, &bytes).with_context(|| format!("writing {}", local.display()))?;
    std::fs::set_permissions(local, std::fs::Permissions::from_mode(mode & 0o777))
        .with_context(|| format!("setting permissions on {}", local.display()))?;
    Ok(bytes.len())
}

/// Non-Unix hosts have no `mode` bits of their own to restore — write the
/// content and leave permissions at whatever this platform defaults to.
#[cfg(not(unix))]
fn write_copy_from_response(local: &Path, content_base64: &str, _mode: u32) -> Result<usize> {
    let bytes = B64
        .decode(content_base64)
        .context("decoding file content from guest agent")?;
    std::fs::write(local, &bytes).with_context(|| format!("writing {}", local.display()))?;
    Ok(bytes.len())
}

/// Parse the command line. This is its own function, and runs before the async runtime starts, because building the clap
/// tree (`Cli::command()`) needs several MiB of stack in a debug build. Called from inside `run`, whose own frame is
/// about 4 MiB in a debug build, it overflowed the 8 MiB main-thread stack.
///
/// A command line that names a VM is parsed twice: once to learn where its VMs live, once to resolve the names there.
#[inline(never)]
fn parse_cli() -> (Cli, bool) {
    let color = if std::env::var_os("NO_COLOR").is_some() {
        ColorChoice::Never
    } else if std::env::var_os("FORCE_COLOR").is_some()
        || std::env::var_os("CLICOLOR_FORCE").is_some()
        || std::io::stdout().is_terminal()
    {
        ColorChoice::Always
    } else {
        ColorChoice::Auto
    };
    let ((cli, explicit), vm_refs) = output::defer_vm_refs(|| parse_args(color));
    // The runtime-resolved commands take the VM as a string.
    let late = matches!(cli.command, Command::PortForward(_) | Command::Guard { .. });
    if !vm_refs && !late {
        return (cli, explicit);
    }
    output::set_vm_source(vm_source(&cli));
    if vm_refs {
        parse_args(color)
    } else {
        (cli, explicit)
    }
}

/// The VMs of whatever this command talks to: the daemon of `--server` / `--context` / the current context, else the
/// local state directory (`--state-dir`, else the config's). A remote daemon that cannot be asked is an error, never a
/// reason to look at the local state: the same name there is another VM.
fn vm_source(cli: &Cli) -> Result<output::VmSource, String> {
    let remote = remote::endpoint(
        cli.server.clone(),
        cli.server_token.clone(),
        cli.context.as_deref(),
    )
    .map_err(|e| format!("{e:#}"))?;
    let Some(r) = remote else {
        let cfg = load_cfg(cli).map_err(|e| format!("{e:#}"))?;
        return output::local_vm_source(&cfg.state_dir);
    };
    // A runtime of its own: this runs between the two parses, outside the main one.
    let vms = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("starting the async runtime: {e}"))?
        .block_on(r.vm_index())
        .map_err(|e| format!("cannot list the VMs of {}: {e:#}", r.base()))?;
    Ok(output::VmSource {
        vms,
        origin: r.base().to_owned(),
    })
}

#[inline(never)]
fn parse_args(color: ColorChoice) -> (Cli, bool) {
    let grouped = styles::after_help();
    let base = Cli::command();
    let mut help = grouped.clone();
    let at = help
        .find("Exit codes")
        .and_then(|i| help[..i].rfind("\n\n"))
        .unwrap_or(help.len());
    help.insert_str(at, &styles::other_commands(&base, &grouped));
    let mut cmd = base
        .color(color)
        .override_usage("fluxctl [OPTIONS] <COMMAND>")
        .after_help(help)
        // Clap cannot group subcommands into sections (Cobra can). Hide the
        // flat Commands list so our Cilium-style grouped after_help is the
        // only command listing; parsing/completions are unaffected.
        .mut_subcommands(|s| s.hide(true));
    let matches = cmd.get_matches_mut();
    // `fleet` prints tables on a terminal unless `-o`/`FLUXCTL_OUTPUT` asks for a format.
    let explicit = !matches!(
        matches.value_source("output_format"),
        None | Some(clap::parser::ValueSource::DefaultValue)
    );
    (
        Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit()),
        explicit,
    )
}

/// `fluxctl completions SHELL`. Like `parse_cli`, this runs from `main` before the async runtime: building the clap tree
/// again (`Cli::command()`) needs several MiB of stack in a debug build, and `run`'s own frame had already used most of
/// the 8 MiB main-thread stack, so doing it there overflowed.
#[inline(never)]
fn print_completions(shell: clap_complete::Shell) -> Result<()> {
    use std::io::Write;
    let mut buf = Vec::new();
    clap_complete::generate(shell, &mut Cli::command(), "fluxctl", &mut buf);
    match std::io::stdout().write_all(&buf) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        other => other?,
    }
    Ok(())
}

/// Stack of each runtime worker thread. Only the pages a thread touches are committed.
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Stack of the thread that drives the command. `run`'s future is polled there, and in a debug build its frames
/// outgrew the main thread's 8 MiB (`sandbox run` overflowed). Only the pages a thread touches are committed.
const CLI_STACK_BYTES: usize = 32 * 1024 * 1024;

/// Refuses a VM name another VM on this host already has.
async fn name_is_free(m: &fluxvm_scheduler::VmManager, name: &str) -> Result<()> {
    let index: Vec<(Uuid, String)> = m
        .list()
        .await
        .into_iter()
        .filter(|v| !v.is_failed_create())
        .map(|v| (v.id, v.name))
        .collect();
    output::name_is_free(&index, name).map_err(anyhow::Error::msg)
}

/// [`fluxvm_core::model::VmRecord::is_failed_create`] for a record the daemon sent.
fn is_failed_create_json(v: &serde_json::Value) -> bool {
    v["status"] == "failed"
        && v["labels"]
            .get(fluxvm_core::model::CREATE_FAILED_LABEL)
            .is_some()
}

/// [`name_is_free`] against a remote daemon (the VMs this token can see).
async fn remote_name_is_free(r: &remote::Remote, name: &str) -> Result<()> {
    let list = r
        .call(reqwest::Method::GET, "/v1/vms?all=true", None)
        .await?;
    let index: Vec<(Uuid, String)> = list["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| !is_failed_create_json(v))
        .filter_map(|v| {
            Some((
                v["id"].as_str()?.parse().ok()?,
                v["name"].as_str()?.to_owned(),
            ))
        })
        .collect();
    output::name_is_free(&index, name).map_err(anyhow::Error::msg)
}

/// Install the cloud instance-metadata guard when this host is (or is configured to be treated as) a cloud VM.
/// `network.block_metadata_from_guests`: `auto` (default) acts only on a recognised AWS/GCP/Azure VM; `true` forces
/// it and refuses to start without it; `false` leaves it off. Non-cloud hosts are untouched by default.
fn install_metadata_guard(cfg: &fluxvm_core::config::Config) -> Result<()> {
    use fluxvm_core::cloud_host::{GuardMode, detect_at};
    let mode = cfg.network.block_metadata_from_guests;
    let det = detect_at(std::path::Path::new("/"));
    if !mode.wanted(det.provider) {
        if det.provider.is_cloud() {
            tracing::warn!(
                provider = det.provider.as_str(),
                "metadata guard is OFF on a cloud host (network.block_metadata_from_guests = false): guests can reach the instance credentials"
            );
        }
        return Ok(());
    }
    match fluxvm_network::metadata_guard::apply() {
        Ok(a) => {
            tracing::info!(provider = det.provider.as_str(), "cloud metadata guard installed");
            if let Err(e) = a.bridge {
                tracing::warn!(error = %e, "metadata guard: bridge table not installed; frames switched inside a bridge are not covered");
            }
            Ok(())
        }
        Err(e) if mode == GuardMode::On => Err(e.context(
            "network.block_metadata_from_guests = true but the metadata guard could not be installed",
        )),
        Err(e) => {
            tracing::error!(error = %format!("{e:#}"), "metadata guard NOT installed on a cloud host: guests may reach the instance metadata service; run the daemon as root with nftables installed");
            Ok(())
        }
    }
}

fn main() -> Result<()> {
    support_cmd::install_crash_hook();
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "fluxvm=info,tower_http=info".into()),
        )
        .init();
    let (cli, output_explicit) = parse_cli();
    // Docker owns the terminal, exit status and plugin arguments. Dispatch before
    // FluxVM inspects argv for auditing or connects to a daemon.
    if let Command::Docker { command } = &cli.command {
        match command {
            DockerCommand::Forward(args) => return docker_host::exec_cli(None, args),
            DockerCommand::Cli { socket, args } => {
                return docker_host::exec_cli(socket.as_deref(), args);
            }
            _ => {}
        }
    }
    if let Command::Completions { shell } = &cli.command {
        return print_completions(*shell);
    }
    // A command that changes something leaves one record in the audit log when it ends (`fluxctl audit ls`). Against a
    // remote daemon the daemon records it instead.
    let audit_action = fluxvm_scheduler::audit::describe_cli(&std::env::args().collect::<Vec<_>>());
    let audit_dir = audit_action
        .as_ref()
        .filter(|_| remote::from_argv_env().is_none())
        .and_then(|_| load_cfg(&cli).ok())
        .map(|c| c.state_dir);
    let command = std::thread::Builder::new()
        .name("fluxctl".into())
        .stack_size(CLI_STACK_BYTES)
        .spawn(move || -> Result<()> {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                // The daemon nests large futures (an agent session create overflowed the 2 MiB default and aborted it).
                .thread_stack_size(WORKER_STACK_BYTES)
                .build()
                .context("starting the async runtime")?
                .block_on(async move {
                    let result = run(cli, output_explicit).await;
                    if let (Some(a), Some(dir)) = (&audit_action, &audit_dir)
                        && !kube_backups::SKIP_AUDIT.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        audit_cmd::record_cli(dir, a, &result);
                    }
                    result
                })
        })
        .context("starting the command thread")?;
    // A panic there has already been reported by the crash hook; carry it on so the exit status stays a panic's.
    let result = command
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    // A command run in a guest failed: fluxctl itself did its job, but exits with the guest's status.
    if result.is_ok()
        && let Some(status) = guest_exit::failed()
    {
        std::process::exit(status);
    }
    result
}

async fn run(cli: Cli, output_explicit: bool) -> Result<()> {
    // `vm <verb>` becomes the command it names; a user still typing the old hyphenated name gets a one-line pointer at the
    // new one on a terminal (nothing is printed to a pipe or a script's captured output).
    let cli = {
        if let Some((old, new)) = renamed_verb(&cli.command)
            && std::io::stderr().is_terminal()
        {
            eprintln!("note: `fluxctl {old}` is now `fluxctl {new}`; the old name keeps working");
        }
        Cli {
            command: lift_vm_group(cli.command),
            ..cli
        }
    };
    kube_apple::set_vm_source(kube_apple::vm_source_env(
        cli.config.as_deref(),
        cli.state_dir.as_deref(),
        cli.server.as_deref(),
        cli.server_token.as_deref(),
        cli.context.as_deref(),
    ));
    if !matches!(
        &cli.command,
        Command::Completion { .. }
            | Command::Completions { .. }
            | Command::Config { .. }
            | Command::Upgrade(_)
            | Command::Kernel { .. }
    ) {
        completion_cmd::offer_once(cli.config.as_deref());
    }
    if let Command::Completion { command } = &cli.command {
        return completion_cmd::run(command);
    }
    if let Command::Templates { command } = &cli.command {
        let Some(job) = templates_cmd::env_job(command)? else {
            return templates_cmd::run(command);
        };
        // A VM environment makes a VM: through a daemon, or the local state directory. Boxed to keep `main`'s frame small.
        let code = match remote::endpoint(
            cli.server.clone(),
            cli.server_token.clone(),
            cli.context.as_deref(),
        )? {
            Some(r) => {
                let url = Some(r.base().to_owned());
                Box::pin(vm_env_up::run_command(&r, None, url, &job)).await?
            }
            None => {
                let cfg = load_cfg(&cli)?;
                let m = manager(cfg.clone()).await?;
                Box::pin(vm_env_up::run_command(
                    &run::Local(&m),
                    Some(cfg),
                    None,
                    &job,
                ))
                .await?
            }
        };
        std::process::exit(code);
    }
    if let Command::Kernel { command } = &cli.command {
        return kernel_cmd::run(command).await;
    }
    if let Command::Upgrade(a) = &cli.command {
        return upgrade_cmd::run(a, cli.config.as_deref()).await;
    }
    if let Command::Cheatsheet { json } = &cli.command {
        if *json {
            println!("{}", output::json_pretty(&fluxvm_core::cheatsheet::json())?);
        } else {
            print!("{}", fluxvm_core::cheatsheet::text());
        }
        return Ok(());
    }
    if let Command::WhatIf(args) = &cli.command {
        std::process::exit(whatif::run(args)?);
    }
    if let Command::Config { command } = &cli.command {
        let config = default_config::effective(cli.config.as_deref());
        // With a FILE argument, that file is checked and the output names it.
        if matches!(command, config_check::ConfigCommand::Check(a) if a.file.is_none()) {
            eprintln!("{}", default_config::describe_now(cli.config.as_deref()));
        }
        std::process::exit(config_check::run(command, config.as_deref())?);
    }
    if let Command::ExecPolicy { command } = &cli.command {
        std::process::exit(exec_policy_check::run(command)?);
    }
    if let Command::Explain(args) = &cli.command {
        std::process::exit(explain::run(args)?);
    }
    // The docker context is a few files in the Docker CLI's config directory: no daemon, no VM manager, no root.
    if let Command::Docker {
        command: DockerCommand::Context { command },
    } = &cli.command
    {
        return docker_context_cmd::run(command.clone());
    }
    if let Command::Docker {
        command: DockerCommand::Builds(a),
    } = &cli.command
    {
        return docker_builds_cmd::run(a.clone());
    }
    if let Command::VmSpec { command } = &cli.command {
        std::process::exit(vm_spec::run(command, cli.config.as_deref())?);
    }
    if let Command::HostCompat { command } = &cli.command {
        std::process::exit(host_plan::run_host_compat(command)?);
    }
    if let Command::Place { command } = &cli.command {
        std::process::exit(host_plan::run_place(command)?);
    }
    if let Command::BenchReport { command } = &cli.command {
        std::process::exit(host_plan::run_bench(command)?);
    }
    if let Command::VsockProxy { socket, port } = &cli.command {
        return fluxvm_apple::ssh::vsock_proxy(socket, *port);
    }
    if let Command::ImportCompose { file, name, output } = &cli.command {
        return import_compose(file, name.as_deref(), output.as_deref());
    }
    if let Command::Mcp { command } = &cli.command {
        let out = match command {
            McpCommand::Serve { .. } => None,
            McpCommand::Install {
                client,
                project,
                allow_write,
                with_token,
                name,
                dry_run,
            } => {
                // The Homebrew `opt` path, not the versioned Cellar one, so the entry survives `brew upgrade`.
                let exe = stable_exe::stable_exe().context("locating fluxctl")?;
                let mut args = Vec::new();
                if let Some(c) = &cli.context {
                    args.extend(["--context".to_owned(), c.clone()]);
                }
                args.extend(["mcp".to_owned(), "serve".to_owned()]);
                if *allow_write {
                    args.push("--allow-write".into());
                }
                let mut env = Vec::new();
                if let Some(s) = &cli.server {
                    env.push(("FLUXVM_URL".to_owned(), s.clone()));
                }
                if let Some(c) = &cli.config {
                    let c = c.canonicalize().unwrap_or_else(|_| c.clone());
                    env.push(("FLUXVM_CONFIG".to_owned(), c.display().to_string()));
                }
                if *with_token {
                    let t = cli
                        .server_token
                        .clone()
                        .context("--with-token needs --server-token or FLUXVM_TOKEN")?;
                    env.push(("FLUXVM_TOKEN".to_owned(), t));
                }
                let entry = mcp_install::Entry {
                    command: exe.display().to_string(),
                    args,
                    env,
                };
                Some(mcp_install::install(
                    *client, *project, name, &entry, *dry_run,
                )?)
            }
            McpCommand::Uninstall {
                client,
                project,
                name,
            } => Some(mcp_install::uninstall(*client, *project, name)?),
            McpCommand::Status { project, name } => Some(mcp_install::status(*project, name)?),
        };
        if let Some(out) = out {
            if let (McpCommand::Install { dry_run: true, .. }, Some(snippet)) =
                (command, out.get("entry").and_then(|v| v.as_str()))
            {
                eprintln!("# {}", out["path"].as_str().unwrap_or_default());
                println!("{snippet}");
            } else {
                println!("{}", output::json_pretty(&out)?);
            }
            return Ok(());
        }
    }
    if let Command::User { command } = cli.command {
        return user_cmd::run(
            command,
            default_config::for_editing(cli.config.as_deref()).as_deref(),
        );
    }
    if let Command::Token { command } = cli.command {
        return token_cmd::run(
            command,
            default_config::for_editing(cli.config.as_deref()).as_deref(),
        );
    }
    if let Command::Studio { command } = cli.command {
        std::process::exit(studio_publish::run(
            command,
            default_config::for_editing(cli.config.as_deref()).as_deref(),
        )?);
    }
    if let Command::Service { command } = &cli.command {
        let mut after: Option<studio_publish::PublishArgs> = None;
        let out = match command {
            ServiceCommand::Expose { mode, args } => {
                eprintln!(
                    "# NOTE: `fluxctl studio publish` is the supported path (it applies, checks and can undo all of this)."
                );
                print!("{}", expose::render(*mode, args));
                return Ok(());
            }
            ServiceCommand::Install {
                force,
                expose: mode,
                publish,
            } => {
                let listen = load_cfg(&cli)?.listen;
                // The agent gets an explicit --config when there is a config file (the default one counts), so what
                // it runs with is visible in the plist and does not depend on a lookup.
                let config = default_config::effective(cli.config.as_deref());
                let plist = launch_agent::install(
                    config.as_deref(),
                    cli.listen.as_deref(),
                    cli.state_dir.as_deref(),
                    &listen,
                    *force,
                )?;
                if let Some(mode) = mode {
                    let mut pa = publish.clone();
                    pa.mode = Some(match mode {
                        expose::ExposeMode::Gateway => studio_publish::Mode::Gateway,
                        expose::ExposeMode::Proxy => studio_publish::Mode::Proxy,
                    });
                    after = Some(pa);
                }
                serde_json::json!({"ok": true, "plist": plist, "label": launch_agent::LABEL})
            }
            ServiceCommand::Uninstall => {
                serde_json::json!({"ok": true, "removed": launch_agent::uninstall()?})
            }
            ServiceCommand::Status => launch_agent::status()?,
        };
        println!("{}", output::json_pretty(&out)?);
        if let Some(pa) = after {
            std::process::exit(studio_publish::run_publish(
                &pa,
                default_config::for_editing(cli.config.as_deref()).as_deref(),
            )?);
        }
        return Ok(());
    }
    if let Command::Apple(_) = &cli.command {
        let Command::Apple(args) = cli.command else {
            unreachable!()
        };
        return mac_ux_status::run(args).await;
    }
    if let Command::MacFleet { .. } = &cli.command {
        let Command::MacFleet { command } = cli.command else {
            unreachable!()
        };
        return tokio::task::block_in_place(|| mac_fleet::run(command));
    }
    if matches!(&cli.command, Command::Cluster { command } if !matches!(command, cluster::ClusterCommand::Status(_)))
    {
        let Command::Cluster { command } = cli.command else {
            unreachable!()
        };
        return cluster::run(command).await;
    }
    if let Command::Recipe { .. } = &cli.command {
        let Command::Recipe { command } = cli.command else {
            unreachable!()
        };
        return tokio::task::block_in_place(|| recipes::run(command));
    }
    if let Command::Gateway { .. } = &cli.command {
        let Command::Gateway { command } = cli.command else {
            unreachable!()
        };
        // Exit codes are part of the contract: 0 passed, 1 a probe failed, 2 usage or kubectl error.
        let code = tokio::task::block_in_place(|| gateway::run(command));
        std::process::exit(code);
    }
    if let Command::Agents { .. } = &cli.command {
        let Command::Agents { command } = cli.command else {
            unreachable!()
        };
        std::process::exit(agents_cmd::run(command)?);
    }
    if let Command::HelperAgent { .. } = &cli.command {
        let Command::HelperAgent { command } = cli.command else {
            unreachable!()
        };
        let out = tokio::task::block_in_place(|| helper_agent::run(command))?;
        println!("{}", output::json_pretty(&out)?);
        return Ok(());
    }
    if let Command::NodeAgent { command } = &cli.command {
        let out = match command {
            node_agent::NodeAgentCommand::Install(a) => {
                let plist = node_agent::install(a)?;
                serde_json::json!({"ok": true, "plist": plist, "label": node_agent::LABEL})
            }
            node_agent::NodeAgentCommand::Uninstall => {
                serde_json::json!({"ok": true, "removed": node_agent::uninstall()?})
            }
            node_agent::NodeAgentCommand::Status => node_agent::status()?,
        };
        println!("{}", output::json_pretty(&out)?);
        return Ok(());
    }
    let format = cli.output;
    // The forwards are records on this machine: no daemon (local or remote) is needed to see or stop them.
    if let Command::PortForward(a) = &cli.command
        && (a.list || a.stop)
    {
        return port_forward::list_or_stop(a, format);
    }
    if let Command::Mcp {
        command: McpCommand::Serve { allow_write },
    } = &cli.command
    {
        let remote = match remote::endpoint(
            cli.server.clone(),
            cli.server_token.clone(),
            cli.context.as_deref(),
        )? {
            Some(r) => r,
            None => {
                let cfg = load_cfg(&cli)?;
                remote::Remote::new(&cfg.listen, cli.server_token.clone())
            }
        };
        return mcp::serve(remote, *allow_write).await;
    }
    if let Command::Context { command } = cli.command {
        return run_context(command, format);
    }
    if let Command::Quickstart {
        name,
        api_port,
        dry_run,
    } = &cli.command
    {
        anyhow::ensure!(
            cli.server.is_none() && cli.context.is_none(),
            "`fluxctl quickstart` sets up this computer; drop --server/--context (use `fluxctl context use` to drive another one)"
        );
        let cfg = load_cfg(&cli)?;
        let mut global = Vec::new();
        if let Some(c) = &cli.config {
            global.extend(["--config".to_owned(), c.display().to_string()]);
        }
        if let Some(l) = &cli.listen {
            global.extend(["--listen".to_owned(), l.clone()]);
        }
        if let Some(d) = &cli.state_dir {
            global.extend(["--state-dir".to_owned(), d.display().to_string()]);
        }
        return start_cmd::run(start_cmd::Options {
            name: name.clone(),
            api_port: *api_port,
            dry_run: *dry_run,
            global,
            listen: cfg.listen,
            state_dir: cfg.state_dir,
        });
    }
    if let Command::Dashboard { no_open } = cli.command {
        let base = match remote::endpoint(cli.server.clone(), None, cli.context.as_deref())? {
            Some(r) => r.base().to_owned(),
            None => {
                let listen = load_cfg(&cli)?.listen;
                let listen = listen
                    .replace("0.0.0.0", "127.0.0.1")
                    .replace("[::]", "[::1]");
                remote::Remote::new(&listen, None).base().to_owned()
            }
        };
        let url = format!("{base}/console/");
        println!("{url}");
        if !no_open
            && let Some(opener) = browser_opener(
                cfg!(target_os = "macos"),
                std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()),
                std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
            )
        {
            // A missing opener (no xdg-open) is not an error: the URL is already printed.
            if let Err(e) = std::process::Command::new(opener).arg(&url).status() {
                eprintln!("could not open a browser ({opener}): {e}");
            }
        }
        return Ok(());
    }
    if let Command::Up { fleet, .. } | Command::Down { fleet, .. } | Command::Ps { fleet, .. } =
        &cli.command
        && let Some(central) = fleet.fleet.clone()
    {
        return run_stack_on_fleet(
            &central,
            fleet.fleet_token.clone(),
            cli.server_token.clone(),
            cli.command,
        )
        .await;
    }
    if let Command::Vz {
        command: VzCommand::Doctor { json },
    } = &cli.command
    {
        let cfg = load_cfg(&cli).ok();
        let healthz = match &cfg {
            Some(c) => Some(daemon_get(c, "/healthz", None).await.is_ok()),
            None => None,
        };
        let state_dir = cfg
            .as_ref()
            .map(|c| c.state_dir.clone())
            .unwrap_or_else(std::env::temp_dir);
        let checks = vz_doctor::evaluate(&vz_doctor::gather(&state_dir, healthz));
        if *json {
            println!("{}", output::json_pretty(&vz_doctor::render_json(&checks))?);
        } else {
            print!("{}", vz_doctor::render_text(&checks));
        }
        if vz_doctor::worst(&checks) == vz_doctor::Status::Fail {
            std::process::exit(1);
        }
        return Ok(());
    }
    if let Command::VmImage { command } = cli.command {
        return run_vm_image(command).await;
    }
    if let Command::Import(a) = &cli.command {
        return share_cmd::run_import(a).await;
    }
    // `mac supervise --install` and `mac schedule install` told nothing about a daemon: their LaunchAgent gets this
    // Mac's, without which it could do nothing.
    let mut cli = cli;
    if let Command::Mac { command } = &mut cli.command
        && let Some((daemon, daemon_context)) = command.agent_install()
        && !mac_local::names_daemon(
            daemon.as_deref(),
            daemon_context,
            cli.server.as_deref(),
            cli.context.as_deref(),
            &contexts::Contexts::load()?,
        )?
    {
        let state_dir_alone =
            cli.state_dir.is_some() && cli.listen.is_none() && cli.config.is_none();
        let mut cfg = Config::load(cli.config.as_deref())?;
        if let Some(l) = &cli.listen {
            cfg.listen = l.trim().to_owned();
        }
        let url = mac_local::for_install(&cfg, state_dir_alone)?;
        mac_local::note_if_silent(&url);
        *daemon = Some(url);
    }
    if let Command::Mac { command } = &cli.command
        && command.is_client_side()
    {
        let Command::Mac { command } = cli.command else {
            unreachable!()
        };
        return mac_cmd::run(command).await;
    }
    if matches!(cli.command, Command::Find(_)) {
        let r = match remote::endpoint(
            cli.server.clone(),
            cli.server_token.clone(),
            cli.context.as_deref(),
        )? {
            Some(r) => r,
            None => remote::Remote::new(&load_cfg(&cli)?.listen, cli.server_token.clone()),
        };
        let Command::Find(a) = cli.command else {
            unreachable!()
        };
        return find_cmd::run(&r, &a).await;
    }
    if matches!(cli.command, Command::Audit { .. }) {
        let r = remote::endpoint(
            cli.server.clone(),
            cli.server_token.clone(),
            cli.context.as_deref(),
        )?;
        let cfg = if r.is_none() {
            Some(load_cfg(&cli)?)
        } else {
            None
        };
        let Command::Audit { command } = cli.command else {
            unreachable!()
        };
        let src = match (&r, &cfg) {
            (Some(r), _) => audit_cmd::Source::Remote(r),
            (None, Some(c)) => audit_cmd::Source::Local(&c.state_dir),
            (None, None) => unreachable!("a local read always loads the config"),
        };
        return audit_cmd::run(command, src).await;
    }
    if let Command::Image { command } = cli.command {
        return run_image(command, format, cli.state_dir.clone()).await;
    }
    if let Command::Scan(a) = &cli.command {
        let cfg = load_cfg(&cli)?;
        let code = scan_cmd::run(a, &cfg)?;
        std::process::exit(code);
    }
    if !matches!(cli.command, Command::Serve)
        && let Some(r) = remote::endpoint(
            cli.server.clone(),
            cli.server_token.clone(),
            cli.context.as_deref(),
        )?
    {
        let state_dir = load_cfg(&cli).ok().map(|c| c.state_dir);
        return run_remote(&r, cli.command, format, state_dir).await;
    }
    // The loops a LaunchAgent runs need a daemon: with none named, it is this Mac's.
    if let Command::Mac { command } = &cli.command
        && command.uses_local_daemon()
    {
        let state_dir_alone =
            cli.state_dir.is_some() && cli.listen.is_none() && cli.config.is_none();
        let url = mac_local::url(&load_cfg(&cli)?, state_dir_alone)?;
        let r = remote::Remote::new(&url, cli.server_token.clone());
        let Command::Mac { command } = cli.command else {
            unreachable!()
        };
        return Box::pin(mac_cmd::run_daemon(&r, command)).await;
    }
    let cfg = load_cfg(&cli)?;
    let config_note = default_config::describe_now(cli.config.as_deref());
    if let Command::Events(args) = &cli.command {
        return events_cmd::run(
            args.clone(),
            events_cmd::Where::Local(&cfg.state_dir),
            format,
        )
        .await;
    }
    if let Command::Alerts(args) = &cli.command {
        // The daemon on this machine knows about Mac instances and machine health; without one, the logs are read.
        // `--state-dir` alone names a folder, which a daemon at the default address may not be serving.
        let listen = cfg
            .listen
            .replace("0.0.0.0", "127.0.0.1")
            .replace("[::]", "[::1]");
        let r = remote::Remote::new(&listen, cli.server_token.clone());
        let daemon = (cli.state_dir.is_none() || cli.listen.is_some()).then_some(&r);
        let at = alerts_cmd::Where::ThisMachine(daemon, &cfg.state_dir);
        let code = alerts_cmd::run(args.clone(), at).await;
        if code != 0 {
            std::process::exit(code);
        }
        return Ok(());
    }
    if let Command::Quota {
        token: Some(token), ..
    } = &cli.command
    {
        println!("{}", daemon_get(&cfg, "/v1/quotas/me", Some(token)).await?);
        return Ok(());
    }

    // `kube addons` generates text and talks to a host over ssh: no daemon needed.
    if matches!(
        &cli.command,
        Command::Kube {
            command: KubeCommand::Addons { .. }
        }
    ) {
        let Command::Kube {
            command: KubeCommand::Addons { command },
        } = cli.command
        else {
            unreachable!()
        };
        return kube_addons::run(command);
    }

    // `kube run | rm | shell | scale | rollout | expose` talk to the cluster through kubectl, like `gateway`: no daemon needed.
    if let Command::Kube {
        command: KubeCommand::App(_),
    } = &cli.command
    {
        let Command::Kube {
            command: KubeCommand::App(cmd),
        } = cli.command
        else {
            unreachable!()
        };
        let code = tokio::task::block_in_place(|| kube_app_cmd::run(cmd));
        std::process::exit(code);
    }

    // `kube secrets | config | certs | events | top` talk to the cluster through kubectl: no daemon needed.
    if let Command::Kube {
        command: KubeCommand::Ops(_),
    } = &cli.command
    {
        let Command::Kube {
            command: KubeCommand::Ops(cmd),
        } = cli.command
        else {
            unreachable!()
        };
        let code = tokio::task::block_in_place(|| kube_ops::run(cmd));
        std::process::exit(code);
    }

    // `kube drain | uncordon` talk to the cluster through kubectl; `kube lan` and `kube resolver remove | status` only
    // touch this machine. None needs the daemon.
    if matches!(
        &cli.command,
        Command::Kube {
            command: KubeCommand::Drain(_)
                | KubeCommand::Uncordon(_)
                | KubeCommand::Lan { .. }
                | KubeCommand::Resolver {
                    command: KubeResolverCommand::Remove { .. }
                        | KubeResolverCommand::Status { .. }
                }
        }
    ) {
        let Command::Kube { command } = cli.command else {
            unreachable!()
        };
        return match command {
            KubeCommand::Drain(a) => tokio::task::block_in_place(|| kube_drain::run_drain(a)),
            KubeCommand::Uncordon(a) => tokio::task::block_in_place(|| kube_drain::run_uncordon(a)),
            KubeCommand::Lan {
                command: KubeLanCommand::Forward { cluster, args },
            } => {
                kube_lan::require_macos(std::env::consts::OS, "kube lan forward")?;
                kube_lan::forward(&cluster.options()?, &args).await
            }
            KubeCommand::Resolver {
                command: KubeResolverCommand::Remove { confirm },
            } => kube_resolver::remove(&confirm),
            KubeCommand::Resolver {
                command: KubeResolverCommand::Status { cluster, json },
            } => kube_resolver::show_status(&cluster.options()?, json),
            _ => unreachable!(),
        };
    }

    // Listing, verifying, pruning and scheduling k3s backups only read and write files: no daemon needed.
    if let Command::Kube { command } = &cli.command {
        match command {
            KubeCommand::Backups { cluster, json } => {
                return kube_backups::cmd_list(cluster.as_deref(), *json);
            }
            KubeCommand::Backup(a) => {
                if let Some(sub) = a.sub.as_ref()
                    && !matches!(sub, kube_backups::BackupSub::RunDue { .. })
                {
                    return kube_backups::cmd_offline(sub);
                }
            }
            _ => {}
        }
    }

    // `kube prompt` runs on every shell prompt: no daemon, no VmManager, nothing slow.
    if let Command::Kube {
        command:
            KubeCommand::Prompt {
                name,
                plain,
                snippet,
            },
    } = &cli.command
    {
        if let Some(shell) = snippet {
            print!("{}", kube_prompt::snippet(shell, "fluxctl", name)?);
        } else if let Some(line) = kube_prompt::run(name, *plain) {
            println!("{line}");
        }
        return Ok(());
    }

    // Putting the hook in and taking it out only touch the repository's files.
    if let Command::Kube {
        command: KubeCommand::Git { command },
    } = &cli.command
    {
        match command {
            KubeGitCommand::Install { cluster, force } => {
                let exe = stable_exe::stable_exe().context("locating fluxctl")?;
                println!("{}", kube_git::install(&exe, &cluster.options()?, *force)?);
                return Ok(());
            }
            KubeGitCommand::Uninstall => {
                println!("{}", kube_git::uninstall()?);
                return Ok(());
            }
            _ => {}
        }
    }

    // `doctor` only reads: it must work when the daemon is down and without a VmManager.
    // The whole-setup report (the default) reads this machine like `cluster status`; `--classic` and `--host-only` keep
    // the older per-check report below.
    if let Command::Doctor {
        host_only,
        fix,
        more,
    } = &cli.command
        && !host_only
        && !more.classic
    {
        let env = cluster_cmd::Env {
            listen: cfg.listen.clone(),
            state_dir: cfg.state_dir.clone(),
            remote: remote::Remote::new(&cfg.listen, cli.server_token.clone()),
        };
        let mut more = more.clone();
        more.json = more.json || (output_explicit && cli.output == output::OutputFormat::Json);
        let code = setup_doctor_cmd::run(&more, *fix, &env, &cfg).await?;
        std::process::exit(code);
    }
    if let Command::Doctor {
        host_only,
        fix,
        more,
    } = cli.command
    {
        let json = more.json;
        let mut fixed = Vec::new();
        if fix {
            let exe = stable_exe::stable_exe().context("locating fluxctl")?;
            fixed = mcp_install::repair_stale(false, "fluxvm", &exe)?;
        }
        // After a repair the report is taken again, so it shows the state the user is left with.
        let cloud = cloud_doctor::Opts {
            probe_metadata: more.probe_metadata,
            mode: cfg.network.block_metadata_from_guests,
        };
        let mut checks = doctor::gather(&cfg.listen, &cfg.state_dir, host_only).await;
        checks.extend(doctor::cloud_checks(&cloud).await);
        // Readable text unless JSON was asked for (`-o json` or FLUXCTL_OUTPUT); `-o` defaults to json.
        if json || (output_explicit && cli.output == output::OutputFormat::Json) {
            let mut report = doctor::to_json(&checks);
            report["fixed"] = serde_json::Value::Array(fixed);
            println!("{}", output::json_pretty(&report)?);
        } else {
            for f in &fixed {
                println!(
                    "fixed MCP {}: {} -> {}",
                    f["client"].as_str().unwrap_or("client"),
                    f["was"].as_str().unwrap_or("?"),
                    f["now"].as_str().unwrap_or("?")
                );
            }
            print!("{}", doctor::render(&checks));
        }
        std::process::exit(doctor::exit_code(&checks));
    }

    // `cluster status` and `fix` read this machine (and, with an inventory, ssh to Macs): no VmManager, and they work
    // when the daemon is down, which is when they are most needed.
    if matches!(
        cli.command,
        Command::Cluster { .. }
            | Command::Fix(_)
            | Command::SelfTest(_)
            | Command::SupportBundle(_)
            | Command::Share(_)
    ) {
        let env = cluster_cmd::Env {
            listen: cfg.listen.clone(),
            state_dir: cfg.state_dir.clone(),
            remote: remote::Remote::new(&cfg.listen, cli.server_token.clone()),
        };
        let code = match &cli.command {
            Command::Cluster {
                command: cluster::ClusterCommand::Status(a),
            } => cluster_cmd::run_status(a, &env).await?,
            Command::Fix(a) => cluster_cmd::run_fix(a, &env, &cfg.state_dir).await?,
            Command::SelfTest(a) => {
                self_test_cmd::run(a, &env, cfg.docker_sock_path(), cli.server_token.as_deref())
                    .await?
            }
            Command::SupportBundle(a) => support_cmd::run(a, &env, &cfg).await?,
            Command::Share(a) => {
                share_cmd::run(&env.remote, a).await?;
                0
            }
            _ => unreachable!(),
        };
        std::process::exit(code);
    }

    // `status` without an id is the host panel (no write access required).
    // With an id it is machinectl-style VM status and needs the manager.
    if let Command::Status { verbose, id: None } = &cli.command {
        let m = manager(cfg.clone()).await.ok();
        status::print_status(m.as_deref(), &cfg, *verbose).await?;
        return Ok(());
    }
    // Daemon probes talk HTTP to `listen` — no local VmManager / cgroup needed.
    if matches!(
        cli.command,
        Command::Healthz | Command::Readyz | Command::Metrics { .. }
    ) {
        match cli.command {
            Command::Healthz => {
                println!("{}", daemon_get(&cfg, "/healthz", None).await?);
            }
            Command::Readyz => {
                println!("{}", daemon_get(&cfg, "/readyz", None).await?);
            }
            Command::Metrics { token } => {
                print!("{}", daemon_get(&cfg, "/metrics", token.as_deref()).await?);
            }
            _ => unreachable!(),
        }
        return Ok(());
    }

    if let Some(res) = {
        let r = remote::Remote::new(&cfg.listen, cli.server_token.clone());
        match &cli.command {
            Command::Protect(a) => Some(protect_cmd::run_protect(&r, a).await),
            Command::Unprotect(a) => Some(protect_cmd::run_unprotect(&r, a).await),
            Command::Df(a) => Some(df_cmd::run(&r, a).await),
            Command::Prune(a) => Some(prune_cmd::run(&r, a).await),
            Command::Top(a) => Some(top_cmd::run(&r, a).await),
            _ => None,
        }
    } {
        return res;
    }

    if let Command::Usage(a) = &cli.command {
        let r = remote::Remote::new(&cfg.listen, cli.server_token.clone());
        return usage_cmd::run(&r, a, &cfg.usage).await;
    }

    if let Command::Netobs { command } = cli.command {
        // The observer lives in the daemon process: talk to the local daemon's `listen` address.
        let r = remote::Remote::new(&cfg.listen, cli.server_token.clone());
        return netobs::run(&r, command).await;
    }

    if let Command::Agent { command } = cli.command {
        let r = remote::Remote::new(&cfg.listen, cli.server_token.clone());
        return agent_session::run(&r, command).await;
    }

    if let Command::Infer { command } = cli.command {
        let r = remote::Remote::new(&cfg.listen, cli.server_token.clone());
        return infer::run(&r, command).await;
    }

    if let Command::Guest { command } = cli.command {
        let r = remote::Remote::new(&cfg.listen, cli.server_token.clone());
        return guest_cmd::run(&r, command).await;
    }

    if let Command::Fleet {
        central,
        token,
        command,
    } = cli.command
    {
        // Talks to central over HTTP only: building the local manager would create run/state directories it never uses,
        // and fails for any user who cannot write them (a CI runner, a developer laptop).
        return fleet_cli::run(
            &central,
            token.as_deref(),
            command,
            fleet_cli::Out::new(format, output_explicit),
        )
        .await;
    }

    if let Command::Instancetype { command } = cli.command {
        let remote = remote::endpoint(cli.server, cli.server_token, cli.context.as_deref())?;
        return instancetype_cmd::run_instancetype(command, remote, &cfg.state_dir, format).await;
    }
    if let Command::Preference { command } = cli.command {
        let remote = remote::endpoint(cli.server, cli.server_token, cli.context.as_deref())?;
        return instancetype_cmd::run_preference(command, remote, &cfg.state_dir, format).await;
    }
    if let Command::BackupVerify { command } = cli.command {
        // Talks to the object store directly, like `fleet`: no local manager needed.
        let code =
            backup_verify_cmd::run(command, &cfg.state_dir, &cfg.qemu_img_binary, format).await?;
        std::process::exit(code);
    }

    if let Command::Up {
        file,
        services,
        fleet,
        setup,
        ..
    } = &cli.command
    {
        if !up_is_setup(file, services, fleet) {
            setup.reject_for_stack()?;
        } else {
            // Its own boxed future: inlining it into `main` grew `main`'s frame past the 8 MiB stack of a debug build.
            let code = Box::pin(up_setup(setup, &cfg, cli.server_token.clone())).await?;
            std::process::exit(code);
        }
    }

    let m = manager(cfg.clone()).await?;

    match cli.command {
        Command::Cloud(args) => cloud::run(args).await?,
        Command::Status {
            verbose: _,
            id: Some(id),
        } => {
            println!("{}", output::json_pretty(&observed(&m, id).await?)?);
        }
        Command::Status { id: None, .. }
        | Command::Healthz
        | Command::Readyz
        | Command::Metrics { .. }
        | Command::Completions { .. }
        | Command::Completion { .. }
        | Command::Upgrade(_)
        | Command::Kernel { .. }
        | Command::Templates { .. }
        | Command::Cheatsheet { .. }
        | Command::WhatIf(_)
        | Command::Config { .. }
        | Command::ExecPolicy { .. }
        | Command::Explain(_)
        | Command::Fix(_)
        | Command::SelfTest(_)
        | Command::SupportBundle(_)
        | Command::Share(_)
        | Command::Scan(_)
        | Command::Import(_)
        | Command::VmSpec { .. }
        | Command::HostCompat { .. }
        | Command::Place { .. }
        | Command::BenchReport { .. }
        | Command::VsockProxy { .. }
        | Command::ImportCompose { .. }
        | Command::Service { .. }
        | Command::User { .. }
        | Command::Token { .. }
        | Command::Studio { .. }
        | Command::NodeAgent { .. }
        | Command::HelperAgent { .. }
        | Command::Agents { .. }
        | Command::Recipe { .. }
        | Command::Gateway { .. }
        | Command::Apple(_)
        | Command::MacFleet { .. }
        | Command::Cluster { .. }
        | Command::Dashboard { .. }
        | Command::Quickstart { .. }
        | Command::Mcp { .. }
        | Command::Audit { .. }
        | Command::Events(_)
        | Command::Alerts(_)
        | Command::Context { .. }
        | Command::Usage(_)
        | Command::Find(_)
        | Command::Protect(_)
        | Command::Unprotect(_)
        | Command::Df(_)
        | Command::Prune(_)
        | Command::Top(_)
        | Command::Netobs { .. }
        | Command::Agent { .. }
        | Command::Infer { .. }
        | Command::Guest { .. }
        | Command::Doctor { .. }
        | Command::Vm { .. }
        | Command::Quota { token: Some(_), .. } => {
            unreachable!("handled above (`vm` is lifted to its verb)")
        }
        Command::Quota { token: None, name } => {
            println!(
                "{}",
                output::json_pretty(&m.token_quota_usage(name.as_deref()).await?)?
            );
        }
        Command::Restart { target } => run_bulk(&m, target, BulkOp::Restart).await?,
        Command::Label { id, labels } => {
            let patch = fluxvm_core::model::VmPatch {
                name: None,
                labels: labels.into_iter().collect(),
            };
            println!("{}", output::json_pretty(&m.patch(id, patch).await?)?);
        }
        Command::RenameVm { id, new_name } => {
            let patch = fluxvm_core::model::VmPatch {
                name: Some(new_name),
                ..Default::default()
            };
            println!("{}", output::json_pretty(&m.patch(id, patch).await?)?);
        }
        Command::Wait {
            id,
            for_state,
            timeout,
        } => wait_for_vm(&m, id, &for_state, timeout).await?,
        Command::CloneVm { id, new_name } => {
            name_is_free(&m, &new_name).await?;
            println!(
                "{}",
                output::json_pretty(&m.clone_vm(id, new_name, None).await?)?
            );
        }
        Command::ForkVm(ForkArgs {
            id,
            count,
            prefix,
            identity,
            network,
            parallel,
            ready,
            ready_timeout,
            hooks,
        }) => {
            // The same JSON the REST body carries, so the vocabulary is one thing.
            let mut body = serde_json::json!({"count": count});
            if let Some(r) = ready {
                body["ready"] = parse_fork_ready(&r)?;
            }
            if let Some(t) = ready_timeout {
                body["ready_timeout_seconds"] = serde_json::json!(t);
            }
            if !hooks.is_empty() {
                body["hooks"] = serde_json::json!(
                    hooks
                        .iter()
                        .map(|h| h.split_whitespace().collect::<Vec<_>>())
                        .collect::<Vec<_>>()
                );
            }
            if let Some(p) = prefix {
                body["name_prefix"] = serde_json::json!(p);
            }
            if let Some(i) = identity {
                body["identity"] = serde_json::json!(i);
            }
            if let Some(n) = network {
                body["network"] = serde_json::json!(n);
            }
            if let Some(p) = parallel {
                body["parallelism"] = serde_json::json!(p);
            }
            let spec: fluxvm_scheduler::fork::ForkSpec = serde_json::from_value(body)?;
            let report = m.fork_vm_spec(id, spec, None).await?;
            println!(
                "{}",
                output::json_pretty(&serde_json::json!({
                    "items": report.children,
                    "fork": {
                        "parent_snapshot_ms": report.parent_snapshot_ms,
                        "total_ms": report.total_ms,
                        "parallelism": report.parallelism,
                        "children": report.reports,
                    },
                }))?
            );
        }
        Command::SnapshotList { id } => {
            output::print_list(
                format,
                &m.list_vm_snapshots(id).await?,
                output::SNAPSHOT_COLUMNS,
            )?;
        }
        Command::SnapshotDelete { id, tag } => {
            m.delete_vm_snapshot(id, &tag).await?;
            println!("{}", serde_json::json!({"ok": true, "deleted": tag}));
        }
        Command::Serial { id } => run_serial_session(&m, id).await?,
        Command::PortConnect { id, name } => {
            run_stream_session(
                m.open_console_port(id, &name).await?,
                &format!("{id} port {name}"),
            )
            .await?
        }
        Command::Branch { command } => match command {
            BranchCommand::Create { vm, name, labels } => {
                let b = m
                    .create_branch(vm, name, parse_labels(&labels)?, None)
                    .await?;
                println!("{}", output::json_pretty(&b)?);
            }
            BranchCommand::List { vm } => {
                let items = m.list_branches(vm).await?;
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({"items": items}))?
                );
            }
            BranchCommand::Show { id } => {
                let id = local_branch(&m, &id).await?;
                println!("{}", output::json_pretty(&m.get_branch(id).await?)?);
            }
            BranchCommand::Delete { id } => {
                let id = local_branch(&m, &id).await?;
                m.delete_branch(id, None).await?;
                println!("deleted {id}");
            }
            BranchCommand::Diff { a, b } => {
                let a = local_branch(&m, &a).await?;
                let b = local_branch(&m, &b).await?;
                let d = fluxvm_scheduler::branch::diff_branches(
                    &m.get_branch(a).await?,
                    &m.get_branch(b).await?,
                );
                println!("{}", output::json_pretty(&d)?);
            }
            BranchCommand::Export { id, path } => {
                let id = local_branch(&m, &id).await?;
                let out = m.export_branch(id, &path, None).await?;
                println!("exported {id} to {}", out.display());
            }
            BranchCommand::Import { path, name } => {
                let b = m.import_branch(&path, name, None).await?;
                println!("{}", output::json_pretty(&b)?);
            }
            BranchCommand::Prune {
                keep_last,
                older_than,
                source,
                name_prefix,
                yes,
            } => {
                let policy = fluxvm_scheduler::branch::PrunePolicy {
                    keep_last,
                    older_than_secs: older_than,
                    source_vm: source,
                    name_prefix,
                };
                let report = m.prune_branches(&policy, !yes, None).await?;
                println!("{}", output::json_pretty(&report)?);
            }
            BranchCommand::Start {
                id,
                count,
                prefix,
                identity,
                network,
                parallel,
                ready,
                ready_timeout,
                hooks,
            } => {
                let id = local_branch(&m, &id).await?;
                let body = fork_body(
                    count,
                    prefix,
                    identity,
                    network,
                    parallel,
                    ready,
                    ready_timeout,
                    &hooks,
                )?;
                let spec: fluxvm_scheduler::fork::ForkSpec = serde_json::from_value(body)?;
                let report = m.start_branch(id, spec, None).await?;
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({
                        "items": report.children,
                        "fork": {
                            "total_ms": report.total_ms,
                            "parallelism": report.parallelism,
                            "children": report.reports,
                        },
                    }))?
                );
            }
        },
        Command::VmTemplate { command } => match command {
            TemplateCommand::List => {
                output::print_list(format, &m.list_vm_templates()?, output::TEMPLATE_COLUMNS)?
            }
            TemplateCommand::Show { name } => {
                println!("{}", output::json_pretty(&m.get_vm_template(&name)?)?)
            }
            TemplateCommand::Save {
                name,
                spec,
                from_vm,
                description,
                replace,
            } => {
                let req = match (spec, from_vm) {
                    (Some(p), _) => fluxvm_scheduler::templates::spec_from_json(
                        &name,
                        serde_json::from_slice(&std::fs::read(p)?)?,
                    )?,
                    (None, Some(id)) => m.get(id).await?.request,
                    (None, None) => unreachable!("clap requires --spec or --from-vm"),
                };
                let t = m.save_vm_template(&name, description, req, replace).await?;
                println!("{}", output::json_pretty(&t)?);
            }
            TemplateCommand::Delete { name } => {
                m.delete_vm_template(&name).await?;
                println!("{}", serde_json::json!({"ok": true, "deleted": name}));
            }
            TemplateCommand::Create {
                template,
                vm_name,
                labels,
            } => {
                name_is_free(&m, &vm_name).await?;
                let mut vm = m
                    .create(m.vm_template_request(&template, &vm_name).await?)
                    .await?;
                if !labels.is_empty() {
                    vm = m
                        .patch(
                            vm.id,
                            fluxvm_core::model::VmPatch {
                                name: None,
                                labels: labels.into_iter().map(|(k, v)| (k, Some(v))).collect(),
                            },
                        )
                        .await?;
                }
                println!("{}", output::json_pretty(&vm)?);
            }
        },
        Command::Backup {
            id,
            dest,
            name,
            compress,
            all_disks,
            quiesce,
        } => {
            let opts = fluxvm_core::model::BackupOptions {
                dest,
                name,
                compress,
                all_disks,
                quiesce,
            };
            println!("{}", output::json_pretty(&m.backup_vm(id, opts).await?)?)
        }
        Command::Backups => println!("{}", output::json_pretty(&m.list_backups())?),
        Command::BackupDelete { name } => {
            m.delete_backup(&name)?;
            println!("{}", serde_json::json!({"ok": true, "deleted": name}));
        }
        Command::RestoreBackup { id, name } => println!(
            "{}",
            output::json_pretty(&m.restore_backup(id, &name).await?)?
        ),
        Command::MacosPool { command } => {
            let out = match command {
                MacosPoolCommand::List => serde_json::to_value(m.macos_pool_list().await)?,
                MacosPoolCommand::Status => m.macos_pool_status().await,
                MacosPoolCommand::Enroll { id } => {
                    serde_json::to_value(m.macos_pool_enroll(id).await?)?
                }
                MacosPoolCommand::Checkout => serde_json::to_value(m.macos_pool_checkout().await?)?,
                MacosPoolCommand::Return { id } => {
                    serde_json::to_value(m.macos_pool_return(id).await?)?
                }
            };
            println!("{}", output::json_pretty(&out)?)
        }
        Command::Disk { command } => match command {
            DiskCommand::List { id } => {
                output::print_list(format, &m.list_vm_disks(id).await?, output::DISK_COLUMNS)?;
            }
            DiskCommand::Attach {
                id,
                name,
                size_gib,
                path,
                backing,
                kind,
                url,
                read_only,
                caching,
                sync,
                controller,
                usb_bus,
                bus,
                aio,
                cache,
                iothread,
                queues,
                from_vm,
                from_disk,
            } => {
                if let Some(src) = from_vm {
                    let info = m
                        .attach_point_in_time_vm_disk(
                            id,
                            &name,
                            src,
                            from_disk.as_deref().unwrap_or("root"),
                        )
                        .await?;
                    println!("{}", output::json_pretty(&info)?);
                    return Ok(());
                }
                let io: fluxvm_core::model::DiskIo = serde_json::from_value(serde_json::json!({
                    "bus": bus, "aio": aio, "cache": cache, "iothread": iothread, "queues": queues,
                }))?;
                if m.get(id).await?.backend == fluxvm_core::model::BackendKind::Vz {
                    if io != fluxvm_core::model::DiskIo::default() {
                        anyhow::bail!(
                            "--bus, --aio, --cache, --iothread and --queues are QEMU options"
                        );
                    }
                    let disk: fluxvm_core::model::AppleDisk = serde_json::from_value(
                        serde_json::json!({
                            "path": path.unwrap_or_default(), "kind": kind.as_deref().unwrap_or("image"),
                            "url": url, "read_only": read_only,
                            "caching": caching.as_deref().unwrap_or("automatic"),
                            "sync": sync.as_deref().unwrap_or("full"),
                            "controller": controller.as_deref().unwrap_or("virtio"),
                            "usb_bus": usb_bus,
                        }),
                    )?;
                    let info = m.attach_vz_disk(id, &name, disk, size_gib).await?;
                    println!("{}", output::json_pretty(&info)?);
                    return Ok(());
                }
                let info = match (size_gib, path, backing) {
                    (_, Some(path), _) => m.attach_existing_vm_disk(id, &name, &path, &io).await?,
                    (_, None, Some(backing)) => {
                        m.attach_overlay_vm_disk(id, &name, &backing, &io).await?
                    }
                    (Some(size), None, None) => m.attach_vm_disk(id, &name, size, &io).await?,
                    (None, None, None) => anyhow::bail!("set --size-gib, --path or --backing"),
                };
                println!("{}", output::json_pretty(&info)?)
            }
            DiskCommand::Resize { id, name, size_gib } => println!(
                "{}",
                output::json_pretty(&m.resize_vm_disk(id, &name, size_gib).await?)?
            ),
            DiskCommand::Detach { id, name } => {
                m.detach_vm_disk(id, &name).await?;
                println!("{}", serde_json::json!({"ok": true, "detached": name}));
            }
            DiskCommand::Throttle {
                id,
                name,
                iops_total,
                iops_read,
                iops_write,
                bps_total,
                bps_read,
                bps_write,
                iops_total_max,
                bps_total_max,
                burst_seconds,
            } => {
                let throttle = disk_throttle(
                    iops_total,
                    iops_read,
                    iops_write,
                    bps_total,
                    bps_read,
                    bps_write,
                    iops_total_max,
                    bps_total_max,
                    burst_seconds,
                );
                let set = m.set_vm_disk_throttle(id, &name, throttle).await?;
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({"name": name, "throttle": set}))?
                );
            }
        },
        Command::Serve => {
            // eprintln, not tracing: the daemon's log filter only passes `fluxvm*` targets, and this is for the operator.
            eprintln!("{config_note}");
            if cfg.auth.must_authenticate(&cfg.listen) && !cfg.auth.has_credentials() {
                anyhow::bail!(
                    "auth is required for listen={} but no [[auth.tokens]], no Studio user \
                     ([[auth.users]], `fluxctl user add`) and no OIDC is configured — add one, or bind \
                     127.0.0.1 / set auth.require=false for loopback-only lab use",
                    cfg.listen
                );
            }
            cfg.auth
                .exposure_check(&cfg.listen, &cfg.tls)
                .map_err(anyhow::Error::msg)?;
            if cfg.auth.login_configured() {
                tracing::info!(
                    users = cfg.auth.users.len(),
                    secure_cookies = cfg.auth.secure_cookies(&cfg.tls),
                    trusted_proxy = cfg.auth.trusted_proxy,
                    "Studio password login enabled"
                );
                // eprintln, not tracing: the daemon's log filter only passes `fluxvm*` targets, and this is for the operator.
                eprintln!(
                    "Studio password login is on. Create users with: fluxctl user add <name> --role admin"
                );
                if cfg.auth.users.is_empty() {
                    eprintln!(
                        "No Studio users yet, and there is no default account: run the command above on this host. Studio shows the same instructions."
                    );
                }
                if cfg.auth.trusted_proxy && !fluxvm_core::config::is_loopback_listen(&cfg.listen) {
                    tracing::warn!(
                        listen = %cfg.listen,
                        "auth.trusted_proxy is set while listening beyond loopback: firewall the port so only the proxy or gateway can connect, or clients can forge X-Forwarded-For"
                    );
                }
            }
            if cfg.jailer_required() && !cfg.jailer.enabled {
                anyhow::bail!(
                    "Firecracker jailer is required (jailer.enforce or auth.require on \
                     non-loopback listen={}) but jailer.enabled is false — set \
                     [jailer] enabled = true (and an absolute firecracker_binary), or \
                     clear jailer.enforce / use loopback listen for lab",
                    cfg.listen
                );
            }
            if cfg.jailer.enabled {
                tracing::info!(
                    uid = cfg.jailer.uid,
                    gid = cfg.jailer.gid,
                    "Firecracker jailer enabled"
                );
            }
            // Earlier versions left create requests and cloud-init files readable by every local user.
            for (path, e) in fluxvm_core::private_fs::tighten_state(&cfg) {
                tracing::warn!(path = %path.display(), error = %e, "restricting permissions failed");
            }
            m.store.rebuild_quota_ledger().await?;
            m.reap_migration_receivers().await;
            m.sync_receiver_host_quota().await?;
            if !cfg.auth.has_credentials() {
                tracing::warn!(
                    listen = %cfg.listen,
                    "API auth is OFF (no [[auth.tokens]] / OIDC); every request is admin"
                );
            }
            if cfg.auth.oidc_enabled() {
                tracing::info!(
                    issuer = ?cfg.auth.oidc_issuer,
                    audience = ?cfg.auth.oidc_audience,
                    "OIDC bearer JWT validation enabled alongside static tokens"
                );
            } else if cfg.auth.oidc_issuer.is_some() {
                tracing::warn!("auth.oidc_issuer set without auth.oidc_audience — OIDC disabled");
            }
            if let Some((rps, burst)) = cfg.auth.rate_limit_enabled() {
                tracing::info!(rps, burst, "REST API rate limiting enabled");
            } else if cfg.auth.rate_limit_rps.is_some() != cfg.auth.rate_limit_burst.is_some() {
                tracing::warn!(
                    "auth.rate_limit_rps and auth.rate_limit_burst must both be set — rate limiting disabled"
                );
            }
            install_metadata_guard(&cfg)?;
            m.start_reaper();
            m.spawn_autopause_loop();
            m.start_autostart_vms().await;
            if !cfg.sandbox.egress_proxy_listen.is_empty() {
                let addr: std::net::SocketAddr = cfg.sandbox.egress_proxy_listen.parse()?;
                if let Err(e) = fluxvm_network::egress::apply_egress_redirect(addr.port()) {
                    tracing::warn!(error = %e, "egress redirect nftables apply failed");
                }
                let sandbox_cfg = cfg.sandbox.clone();
                tokio::spawn(async move {
                    if let Err(e) = fluxvm_network::egress_proxy::serve(addr, sandbox_cfg).await {
                        tracing::error!(error = %e, "egress proxy exited");
                    }
                });
            }
            #[cfg(target_os = "macos")]
            api::self_control::spawn(m.clone(), &cfg.state_dir);
            api::spawn_mac_backup_scheduler(m.clone());
            fluxvm_scheduler::backup_verify::spawn(
                cfg.state_dir.clone(),
                cfg.qemu_img_binary.clone(),
            );
            // Held until the daemon exits: dropping it stops the observer's pump.
            let _netobs_pump = api::install_netobs(&cfg);
            #[cfg(unix)]
            docker_engine::spawn_if_configured(m.clone(), &cfg);
            // Opt-in minimal Docker Engine API adapter (`FLUXVM_DOCKER_API`); off unless that variable is set.
            api::docker_adapter::spawn_if_enabled(m.clone(), &cfg);
            // Held until the daemon exits.
            let _event_sinks = api::event_sinks::spawn(&cfg).map_err(|e| anyhow::anyhow!(e))?;
            let app = api::router(m);
            if cfg.tls.enabled() {
                // rustls 0.23: select a process-wide CryptoProvider (ring) before
                // any ServerConfig / axum-server TLS bind.
                #[allow(deprecated)] // ring on purpose: changing the TLS provider is not a lint fix
                let _ = rustls::crypto::ring::default_provider().install_default();
                let addr: std::net::SocketAddr = cfg.listen.parse()?;
                let cert = cfg.tls.cert.clone().unwrap();
                let key = cfg.tls.key.clone().unwrap();
                let rustls_config = if let Some(ca) = cfg.tls.client_ca.clone() {
                    build_mtls_config(&cert, &key, &ca).await?
                } else {
                    axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key)
                        .await
                        .context("loading TLS cert/key")?
                };
                tracing::info!(
                    listen = %cfg.listen,
                    mtls = cfg.tls.mtls_enabled(),
                    "API listening (TLS)"
                );
                if cfg.tls.mtls_enabled() {
                    // Identity comes from the verified peer certificate, not request headers.
                    axum_server::bind(addr)
                        .acceptor(api::mtls::IdentityAcceptor::new(rustls_config.get_inner()))
                        .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                        .await?;
                } else {
                    axum_server::bind_rustls(addr, rustls_config)
                        .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
                        .await?;
                }
            } else {
                let listener = TcpListener::bind(&cfg.listen).await?;
                tracing::info!(listen=%cfg.listen, "API listening");
                axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await?;
            }
        }
        Command::Create(args) => {
            let (req, class_snapshot) = fluxvm_scheduler::instancetypes::resolve_create_body(
                &m.cfg.state_dir,
                create::create_body(&args)?,
            )?;
            let mut vm = if args.allow_duplicate_name {
                m.create_allowing_duplicate_name(req).await?
            } else {
                name_is_free(&m, &req.name).await?;
                m.create(req).await?
            };
            if let Some(s) = &class_snapshot {
                vm = fluxvm_scheduler::instancetypes::record_snapshot(&m, vm, s).await?;
            }
            println!("{}", output::json_pretty(&vm)?);
        }
        Command::List { selector, all } => {
            let mut items = m.try_list().await.context("reading the VM state")?;
            items.iter_mut().for_each(fluxvm_scheduler::show_exited);
            items.retain(|vm| fluxvm_scheduler::vm_listed(vm, all, selector.as_deref()));
            if let Some(sel) = selector.as_deref() {
                let sel = fluxvm_core::model::LabelSelector::parse(sel)?;
                items.retain(|vm| sel.matches(&vm.labels));
            }
            output::print_list(format, &items, output::VM_COLUMNS)?
        }
        Command::Get { id } => println!("{}", output::json_pretty(&observed(&m, id).await?)?),
        Command::Diagnose { id } => {
            let vm = m.get(id).await?;
            let pin_root = std::env::var("FLUXVM_INTEL_PIN_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(|_| fluxvm_intelligence::DEFAULT_PIN_ROOT.into());
            let snapshot = fluxvm_intelligence::snapshot_record(&vm, &pin_root)?;
            let effective = m.network_effective(id).await?;
            let policy: fluxvm_network::dataplane::VmNetworkPolicy = serde_json::from_value(
                effective
                    .get("effective")
                    .cloned()
                    .context("network/effective response has no effective policy")?,
            )?;
            let pod_policy = m.pod_network_policy(id).await?;
            let flows = m.network_flows(id, 256).await?;
            let reasons = fluxvm_network::ebpf::drop_reasons(&m.cfg.sandbox.dataplane, id, 256)
                .unwrap_or_default();
            let report = fluxvm_intelligence::diagnose_vm_with_reasons(
                &snapshot,
                &policy,
                pod_policy.as_ref(),
                &flows,
                &reasons,
            );
            println!("{}", output::json_pretty(&report)?);
        }
        Command::Trace {
            id,
            seconds,
            limit,
            output,
        } => {
            m.get(id).await?;
            let pin_root = std::env::var("FLUXVM_INTEL_PIN_ROOT")
                .map(PathBuf::from)
                .unwrap_or_else(|_| fluxvm_intelligence::DEFAULT_PIN_ROOT.into());
            let events = fluxvm_intelligence::trace_events(id, &pin_root, seconds, limit)?;
            match output.to_ascii_lowercase().as_str() {
                "json" => println!("{}", output::json_pretty(&events)?),
                "jsonl" => {
                    for event in events {
                        println!("{}", serde_json::to_string(&event)?);
                    }
                }
                other => anyhow::bail!("unsupported trace output {other:?}; use json or jsonl"),
            }
        }
        Command::Start { target } => run_bulk(&m, target, BulkOp::Start).await?,
        Command::Stop { target } => run_bulk(&m, target, BulkOp::Stop).await?,
        Command::Pause { id } => println!("{}", output::json_pretty(&m.pause(id).await?)?),
        Command::Resume { id } => {
            println!("{}", output::json_pretty(&m.resume(id).await?)?)
        }
        Command::Hibernate { id } => {
            println!("{}", output::json_pretty(&m.hibernate(id).await?)?)
        }
        Command::Guard { args } => guard_cmd::run_local(&args)?,
        Command::Incident {
            id,
            pcap_seconds,
            pcap_filter,
            memory_dump,
            no_redact,
            log_lines,
            output,
        } => {
            let req =
                diagnostics_request(pcap_seconds, pcap_filter, memory_dump, no_redact, log_lines);
            let token = m.start_diagnostics(id, req).await?.token;
            let job = loop {
                let job = m.get_diagnostics(id, &token).await?;
                if job.state != fluxvm_scheduler::diagnostics::STATE_RUNNING {
                    break job;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            };
            println!("{}", output::json_pretty(&job)?);
            if job.state != fluxvm_scheduler::diagnostics::STATE_DONE {
                anyhow::bail!("diagnostics bundle {token} {}", job.state);
            }
            if let Some(out) = output {
                let path = m
                    .diagnostics_file(id, &token, fluxvm_scheduler::diagnostics::BUNDLE_FILE)
                    .await?;
                let n = std::fs::copy(&path, &out)?;
                eprintln!("wrote {n} bytes to {}", out.display());
            }
        }
        Command::Freeze { id } => {
            m.freeze(id).await?;
            println!("{{\"ok\":true}}");
        }
        Command::Thaw { id } => {
            m.thaw(id).await?;
            println!("{{\"ok\":true}}");
        }
        Command::Frozen { id } => {
            let frozen = m.is_frozen(id).await?;
            println!(
                "{}",
                output::json_pretty(&serde_json::json!({"frozen": frozen}))?
            );
        }
        Command::Resources {
            id,
            cpu_quota_percent,
            memory_max_bytes,
            io_weight,
            pids_max,
            cpuset_cpus,
        } => {
            if cpu_quota_percent.is_none()
                && memory_max_bytes.is_none()
                && io_weight.is_none()
                && pids_max.is_none()
                && cpuset_cpus.is_none()
            {
                anyhow::bail!(
                    "no fields to update; pass at least one of --cpu-quota-percent, \
                     --memory-max-bytes, --io-weight, --pids-max, --cpuset-cpus"
                );
            }
            let cpuset_cpus = cpuset_cpus.map(|s| parse_cpuset_spec(&s)).transpose()?;
            m.set_resources(
                id,
                ResourcePatch {
                    cpu_quota_percent,
                    memory_max_bytes,
                    io_weight,
                    pids_max,
                    cpuset_cpus,
                },
            )
            .await?;
            println!("{{\"ok\":true}}");
        }
        Command::Cpuset { id } => {
            let cpus = m.get_cpuset(id).await?;
            println!(
                "{}",
                output::json_pretty(&serde_json::json!({"cpus": cpus}))?
            );
        }
        Command::Stats { id } => {
            println!("{}", output::json_pretty(&m.metrics(id).await?)?);
        }
        Command::Pressure { id } => {
            println!("{}", output::json_pretty(&m.pressure(id).await?)?);
        }
        Command::Vz { command } => {
            let out = match command {
                VzCommand::Doctor { .. } => {
                    unreachable!("`vz doctor` runs locally before the manager is built")
                }
                VzCommand::Host => fluxvm_scheduler::vz_devices::apple_host_capabilities().await?,
                VzCommand::Ipsw { download } => m.macos_ipsw(download).await?,
                VzCommand::SecureBoot { id } => m.vz_secure_boot_status(id).await?,
                VzCommand::Attestation {
                    command: VzAttestationCommand::Verify { id, trusted_key },
                } => vz_attestation_verify(&m.vz_attestation(id).await?, trusted_key.as_deref())?,
                VzCommand::Network {
                    id,
                    mode: None,
                    interface: _,
                } => m.vz_network_status(id).await?,
                VzCommand::Network {
                    id,
                    mode: Some(mode),
                    interface,
                } => m.vz_network_set(id, &mode, interface.as_deref()).await?,
                VzCommand::Recovery { id, state } => m.vz_recovery_set(id, state == "on").await?,
                VzCommand::Display {
                    command:
                        VzDisplayCommand::Resize {
                            id,
                            width,
                            height,
                            display,
                            ppi,
                        },
                } => {
                    m.vz_display_resize(id, width, height, display, ppi).await?;
                    fluxvm_apple::display_resize_reply(width, height, display, ppi)
                }
                VzCommand::CustomVirtio { id, reset: true } => {
                    m.vz_custom_virtio_reset(id).await?;
                    serde_json::json!({"ok": true})
                }
                VzCommand::CustomVirtio { id, reset: false } => {
                    m.vz_custom_virtio_status(id).await?
                }
                VzCommand::Usb {
                    id,
                    physical: true,
                    attach: Some(registry_id),
                } => {
                    serde_json::json!({"uuid": m.vz_usb_physical_attach(id, registry_id).await?})
                }
                VzCommand::Usb {
                    id, physical: true, ..
                } => serde_json::json!({"items": m.vz_usb_physical_list(id).await?}),
                VzCommand::Usb { id, .. } => serde_json::json!({"items": m.vz_usb_list(id).await?}),
            };
            println!("{}", output::json_pretty(&out)?);
        }
        Command::Balloon { id, set_mib } => {
            println!(
                "{}",
                output::json_pretty(&m.balloon_control(id, set_mib).await?)?
            );
        }
        Command::Memory { id } => {
            println!("{}", output::json_pretty(&m.vm_memory_report(id).await?)?);
        }
        Command::Screenshot {
            id,
            output,
            max_width,
        } => {
            let shot = m.vm_screenshot(id, max_width).await?;
            std::fs::write(&output, &shot.png)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("{}", output.display());
        }
        Command::Signin { command } => {
            let v = match command {
                SigninCommand::Set { id, username } => {
                    let password = read_secret("password: ")?;
                    serde_json::to_value(m.set_vm_signin(id, username, password).await?)?
                }
                SigninCommand::Status { id } => {
                    serde_json::to_value(m.vm_signin_status(id).await?)?
                }
                SigninCommand::Clear { id } => {
                    m.get(id).await?;
                    serde_json::json!({"deleted": m.delete_vm_signin(id).await?})
                }
                SigninCommand::Type {
                    id,
                    mode,
                    no_submit,
                } => {
                    let mode: fluxvm_scheduler::vz_screen::SigninMode =
                        serde_json::from_value(serde_json::Value::String(mode))
                            .context("--mode must be password, username or username_tab")?;
                    m.vm_signin(id, mode, !no_submit).await?;
                    serde_json::json!({"ok": true})
                }
            };
            println!("{}", output::json_pretty(&v)?);
        }
        Command::Input { id, actions, text } => {
            let actions: Vec<fluxvm_scheduler::vz_screen::InputAction> =
                serde_json::from_value(serde_json::Value::Array(input_actions(&actions, text)?))
                    .context("invalid input action")?;
            let n = m.vm_input(id, &actions).await?;
            println!("{}", serde_json::json!({"ok": true, "actions": n}));
        }
        Command::Hotplug { command } => match command {
            HotplugCommand::Cpu { id, add_vcpus } => {
                let vcpus = m.hotplug_cpu(id, add_vcpus).await?;
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({"vcpus": vcpus}))?
                );
            }
            HotplugCommand::Memory { id, add_memory_mib } => {
                let memory_mib = m.hotplug_memory(id, add_memory_mib).await?;
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({"memory_mib": memory_mib}))?
                );
            }
            HotplugCommand::Nic {
                id,
                bridge,
                mac,
                outer,
                netns_path,
                mode,
                guest_ip,
            } => {
                match (bridge.as_deref(), outer.as_deref()) {
                    (None, None) => {
                        anyhow::bail!("hotplug nic needs either --bridge or --outer")
                    }
                    (Some(_), Some(_)) => {
                        anyhow::bail!("--bridge and --outer are mutually exclusive")
                    }
                    (Some(bridge), None) => {
                        if netns_path.is_some() || !guest_ip.is_empty() || mode != "peer-veth" {
                            anyhow::bail!("--netns-path/--guest-ip/--mode apply only with --outer");
                        }
                        m.hotplug_nic(id, bridge.to_string(), mac).await?;
                    }
                    (None, Some(outer)) => {
                        let mode = match mode.as_str() {
                            "peer-veth" => DirectMode::PeerVeth,
                            "l2-uplink" => DirectMode::L2Uplink,
                            other => anyhow::bail!(
                                "unsupported direct mode {other:?}; use peer-veth or l2-uplink"
                            ),
                        };
                        let direct = DirectSpec {
                            outer: outer.to_string(),
                            netns_path,
                            mode,
                            guest_ips: guest_ip,
                        };
                        direct
                            .validate()
                            .map_err(|e| anyhow::anyhow!("invalid direct nic: {e}"))?;
                        m.hotplug_direct_nic(id, direct, mac).await?;
                    }
                }
                println!("{{\"ok\":true}}");
            }
            HotplugCommand::NicUnplug { id, mac, tap } => {
                let req = fluxvm_core::model::UnplugNicRequest { mac, tap };
                req.validate().map_err(|e| anyhow::anyhow!(e))?;
                m.unplug_nic(id, &req).await?;
                println!("{{\"ok\":true}}");
            }
            HotplugCommand::Share {
                id,
                host_path,
                read_only,
            } => {
                if !host_path.is_absolute() {
                    anyhow::bail!("--host-path must be absolute");
                }
                let tag = m.hotplug_share(id, host_path, read_only).await?;
                println!("{}", output::json_pretty(&serde_json::json!({"tag": tag}))?);
            }
        },
        Command::Snapshot { id, tag } => {
            m.create_vm_snapshot(id, &tag).await?;
            println!(
                "{}",
                output::json_pretty(&serde_json::json!({"ok": true, "tag": tag}))?
            );
        }
        Command::StartFromSnapshot { id, tag } => {
            println!(
                "{}",
                output::json_pretty(&m.start_from_snapshot(id, &tag).await?)?
            );
        }
        Command::Console {
            id,
            cols,
            rows,
            command,
        } => {
            if !command.is_empty() {
                let response = m
                    .exec(id, agent_session::guest_command(&command), None)
                    .await?;
                println!("{}", output::json_pretty(&response)?);
                guest_exit::set(guest_exit::of_response(&response));
            } else {
                run_console_session(&m, id, cols, rows).await?;
            }
        }
        Command::Up { file, services, .. } => {
            let (f, dir) = load_stack_file(&file)?;
            let only = (!services.is_empty()).then_some(services.as_slice());
            stack::up(&run::Local(&m), &f, &dir, only).await?;
        }
        Command::Down {
            file,
            stack: name,
            keep,
            ..
        } => {
            let f = stack_for(&file, name.as_deref())?;
            let name =
                name.unwrap_or_else(|| f.as_ref().map(|f| f.name.clone()).unwrap_or_default());
            stack::down(&run::Local(&m), &name, f.as_ref(), keep).await?;
        }
        Command::Ps {
            file, stack: name, ..
        } => {
            let f = stack_for(&file, name.as_deref())?;
            let name =
                name.unwrap_or_else(|| f.as_ref().map(|f| f.name.clone()).unwrap_or_default());
            for [svc, vm, status, ip] in stack::ps(&run::Local(&m), &name).await? {
                println!("{svc:<16} {vm:<28} {status:<10} {ip}");
            }
        }
        Command::Docker { command } => docker_command(&run::Local(&m), command).await?,
        Command::Kube { command } => kube_command(&run::Local(&m), command).await?,
        Command::Run {
            image,
            name,
            cpus,
            memory_mib,
            ports,
            volumes,
            user,
            keep,
            no_warm,
            command,
        } => {
            let code = run::run(
                &run::Local(&m),
                run::RunOptions {
                    image,
                    name,
                    cpus,
                    memory_mib,
                    ports,
                    volumes,
                    user,
                    keep,
                    no_warm,
                    command,
                },
            )
            .await?;
            std::process::exit(code);
        }
        Command::PortForward(a) => {
            let vm = serde_json::to_value(m.get(a.vm_id()?).await?)?;
            let keys = run::daemon_key_identities(&vm, &m.cfg.state_dir);
            port_forward::open(&a, &vm, format, &keys)?;
        }
        Command::Ssh {
            id,
            user,
            port,
            cwd,
            mut ssh_args,
        } => {
            let vm = m.get(id).await?;
            let record = serde_json::to_value(&vm)?;
            run::require_ssh_able(record["status"].as_str().unwrap_or_default(), id)?;
            if cwd {
                ssh_args = ssh_cwd::ssh_args(&record, &std::env::current_dir()?, &ssh_args)?;
            }
            let route = run::ssh_route(&record)?.with_context(|| {
                format!(
                    "VM has no guest_ip yet; wait for it (fluxctl wait {id} --for ip), or use `console`/`login` over vsock"
                )
            })?;
            let user = user.unwrap_or_else(|| run::login_user(&record));
            let mut ssh_args = run::proxied_args(&route, ssh_args);
            ssh_args.splice(
                0..0,
                run::identity_args(&run::daemon_key_identities(&record, &m.cfg.state_dir)),
            );
            run::ssh_session(
                &route.address,
                &user,
                port,
                vm.backend == BackendKind::Vz,
                &ssh_args,
            )
            .await?;
        }
        Command::Show { id } => {
            println!("{}", output::json_pretty(&m.get(id).await?)?);
        }
        Command::Poweroff { id } => {
            m.agent_poweroff(id).await?;
            println!("{{\"ok\":true}}");
        }
        Command::Reboot { id } => {
            m.agent_reboot(id).await?;
            println!("{{\"ok\":true}}");
        }
        Command::Kill { id } => {
            println!("{}", output::json_pretty(&m.kill(id).await?)?);
        }
        Command::Bind {
            id,
            host_path,
            read_only,
        } => {
            if !host_path.is_absolute() {
                anyhow::bail!("host_path must be absolute");
            }
            let tag = m.hotplug_share(id, host_path, read_only).await?;
            println!("{}", output::json_pretty(&serde_json::json!({"tag": tag}))?);
        }
        Command::Enable { id } => {
            m.enable(id).await?;
            println!("{{\"ok\":true,\"enabled\":true}}");
        }
        Command::Disable { id } => {
            m.disable(id).await?;
            println!("{{\"ok\":true,\"enabled\":false}}");
        }
        Command::Logs { id, lines, follow } => {
            let vm = m.get(id).await?;
            tail_vm_log(&vm.log_path, lines.max(1), follow).await?;
        }
        Command::Exec {
            id,
            timeout_seconds,
            policy,
            command,
        } => {
            let policy = match policy {
                Some(path) => {
                    let text = std::fs::read_to_string(&path)
                        .with_context(|| format!("reading policy {}", path.display()))?;
                    Some(
                        fluxvm_scheduler::guest_exec::parse_exec_policy(&text)
                            .with_context(|| format!("parsing policy {}", path.display()))?,
                    )
                }
                None => None,
            };
            let response = m
                .exec_with_policy(
                    id,
                    agent_session::guest_command(&command),
                    timeout_seconds,
                    policy,
                )
                .await?;
            println!("{}", output::json_pretty(&response)?);
            guest_exit::set(guest_exit::of_response(&response));
        }
        Command::Ping { id } => {
            m.agent_ping(id).await?;
            println!("{{\"ok\":true}}");
        }
        Command::CopyTo {
            id,
            local,
            remote,
            mode,
        } => {
            let bytes = read_local_file_for_copy_to(&local)?;
            let response = m.put_file(id, remote, B64.encode(&bytes), mode).await?;
            println!("{}", output::json_pretty(&response)?);
        }
        Command::CopyFrom { id, remote, local } => match m.get_file(id, remote).await? {
            AgentResponse::FileContent {
                content_base64,
                mode,
            } => {
                let n = write_copy_from_response(&local, &content_base64, mode)?;
                println!("{{\"ok\":true,\"bytes\":{n}}}");
            }
            AgentResponse::Error { message } => anyhow::bail!("guest agent error: {message}"),
            other => anyhow::bail!("unexpected response to get-file: {other:?}"),
        },
        Command::Migrate { command } => match command {
            MigrateCommand::Start {
                id,
                destination,
                mode,
                bandwidth_mbps,
                max_downtime_ms,
                multifd_channels,
            } => {
                let request = MigrationStartRequest {
                    destination,
                    mode: parse_migration_mode(&mode)?,
                    bandwidth_mbps,
                    max_downtime_ms,
                    multifd_channels,
                    tls: None,
                    auto_converge: None,
                    compression: None,
                    post_copy: None,
                };
                println!(
                    "{}",
                    output::json_pretty(&m.start_migration(id, &request).await?)?
                );
            }
            MigrateCommand::Status { id } => {
                println!("{}", output::json_pretty(&m.migration_status(id).await?)?);
            }
            MigrateCommand::Cancel { id } => {
                println!("{}", output::json_pretty(&m.cancel_migration(id).await?)?);
            }
            MigrateCommand::Receiver { command } => match command {
                MigrateReceiverCommand::Create {
                    disk,
                    disk_format,
                    vcpus,
                    memory_mib,
                    cpu_model,
                    machine,
                    listen_host,
                    advertise_host,
                    listen_port,
                    expires_in_seconds,
                } => {
                    let request = MigrationReceiverRequest {
                        vcpus,
                        memory_mib,
                        cpu_model,
                        machine,
                        disk,
                        disk_format,
                        listen_host,
                        advertise_host,
                        listen_port,
                        expires_in_seconds,
                        tls: None,
                        record: None,
                        capabilities: Default::default(),
                    };
                    println!(
                        "{}",
                        output::json_pretty(&m.create_migration_receiver(request).await?)?
                    );
                }
                MigrateReceiverCommand::Activate { id, token } => {
                    println!(
                        "{}",
                        output::json_pretty(&m.activate_migration_receiver(id, &token).await?)?
                    );
                }
                MigrateReceiverCommand::Delete { id } => {
                    m.delete_migration_receiver(id).await?;
                    println!("{{\"ok\":true}}");
                }
            },
        },
        Command::Sandbox { command } => match command {
            SandboxCommand::Create { spec } => {
                let req: SandboxCreateRequest = serde_json::from_slice(&std::fs::read(spec)?)?;
                println!(
                    "{}",
                    output::json_pretty(&m.create_sandbox(req, None, None).await?)?
                );
            }
            SandboxCommand::List => {
                let items: Vec<_> = m
                    .list()
                    .await
                    .into_iter()
                    .filter(|v| {
                        v.backend == BackendKind::FluxVm
                            || v.workspace.join("sandbox-proxy.json").exists()
                    })
                    .collect();
                output::print_list(format, &items, output::VM_COLUMNS)?;
            }
            SandboxCommand::Run(args) => {
                let code = sandbox_run::run(sandbox_run::Target::Local(&m), &args).await?;
                std::process::exit(code);
            }
            SandboxCommand::Logs { id, lines } => {
                println!(
                    "{}",
                    output::json_pretty(&m.sandbox_logs(id, lines).await?)?
                );
            }
            SandboxCommand::Inspect { id, unit } => {
                let i = m.container_inspect(id).await?;
                if unit {
                    print!("{}", i.unit);
                } else {
                    println!("{}", output::json_pretty(&i)?);
                }
            }
            SandboxCommand::Runtimes => {
                println!("{}", output::json_pretty(&m.runtime_report())?);
            }
            SandboxCommand::Warm { .. } => {
                anyhow::bail!(
                    "sandbox warm fills the pool in the daemon's background: use --server"
                )
            }
            SandboxCommand::Density => {
                println!("{}", output::json_pretty(&m.sandbox_density().await)?);
            }
            SandboxCommand::Snapshot { id, path } => {
                m.snapshot_sandbox(id, &path).await?;
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({
                        "ok": true,
                        "path": path,
                    }))?
                );
            }
            SandboxCommand::FsRead { id, path } => {
                println!("{}", output::json_pretty(&m.get_file(id, path).await?)?);
            }
            SandboxCommand::FsWrite {
                id,
                path,
                local,
                mode,
            } => {
                let bytes = std::fs::read(&local)
                    .with_context(|| format!("reading {}", local.display()))?;
                let response = m.put_file(id, path, B64.encode(&bytes), mode).await?;
                println!("{}", output::json_pretty(&response)?);
            }
            SandboxCommand::Process {
                id,
                timeout_seconds,
                command,
            } => {
                let cmd = agent_session::guest_command(&command);
                let response = m.exec(id, cmd, timeout_seconds).await?;
                println!("{}", output::json_pretty(&response)?);
                guest_exit::set(guest_exit::of_response(&response));
            }
            SandboxCommand::Speculate {
                id,
                timeout_seconds,
                paths,
                ttl_seconds,
                command,
            } => {
                let paths = (!paths.is_empty()).then_some(paths);
                let cs = m
                    .speculate(
                        id,
                        agent_session::guest_command(&command),
                        timeout_seconds,
                        paths,
                        ttl_seconds,
                    )
                    .await?;
                println!("{}", output::json_pretty(&cs)?);
            }
            SandboxCommand::Changesets { id } => {
                println!("{}", output::json_pretty(&m.changeset_list(id).await?)?);
            }
            SandboxCommand::Changeset { id, cs } => {
                println!("{}", output::json_pretty(&m.changeset_get(id, cs).await?)?);
            }
            SandboxCommand::Approve { id, cs } => {
                let out = m
                    .changeset_decide(
                        id,
                        cs,
                        fluxvm_scheduler::speculate::ChangesetState::Approved,
                    )
                    .await?;
                println!("{}", output::json_pretty(&out)?);
            }
            SandboxCommand::Reject { id, cs } => {
                let out = m
                    .changeset_decide(
                        id,
                        cs,
                        fluxvm_scheduler::speculate::ChangesetState::Rejected,
                    )
                    .await?;
                println!("{}", output::json_pretty(&out)?);
            }
            SandboxCommand::Apply { id, cs } => {
                println!(
                    "{}",
                    output::json_pretty(&m.changeset_apply(id, cs).await?)?
                );
            }
        },
        Command::Qga { command } => match command {
            QgaCommand::Ping { id } => {
                m.qga_ping(id).await?;
                println!("{{\"ok\":true}}");
            }
            QgaCommand::Powershell {
                id,
                timeout_seconds,
                command,
            } => {
                let result = m
                    .qga_powershell(id, command.join(" "), timeout_seconds)
                    .await?;
                println!("{}", output::json_pretty(&result)?);
                guest_exit::set(guest_exit::of_code(result.exit_code));
            }
            QgaCommand::Exec {
                id,
                path,
                timeout_seconds,
                args,
            } => {
                let result = m.qga_exec(id, path, args, timeout_seconds).await?;
                println!("{}", output::json_pretty(&result)?);
                guest_exit::set(guest_exit::of_code(result.exit_code));
            }
            QgaCommand::FirewallOpen {
                id,
                name,
                port,
                protocol,
                timeout_seconds,
            } => {
                let result = m
                    .qga_firewall_open(id, name, port, protocol, timeout_seconds)
                    .await?;
                println!("{}", output::json_pretty(&result)?);
                guest_exit::set(guest_exit::of_code(result.exit_code));
            }
            QgaCommand::FirewallClose {
                id,
                name,
                timeout_seconds,
            } => {
                let result = m.qga_firewall_close(id, name, timeout_seconds).await?;
                println!("{}", output::json_pretty(&result)?);
                guest_exit::set(guest_exit::of_code(result.exit_code));
            }
        },
        Command::Delete { target } => run_bulk(&m, target, BulkOp::Delete).await?,
        Command::Terminate { id } => m.delete(id).await?,
        Command::ImportImage {
            source,
            name,
            no_repair,
            remove_vmware_tools,
        } => {
            let req = image::import::ImportRequest {
                source,
                name,
                repair: !no_repair,
                remove_vmware_tools,
            };
            println!(
                "{}",
                output::json_pretty(&image::import::import_image(&cfg, &req).await?)?
            );
        }
        Command::BuildImage { spec } => {
            let req: BuildImageRequest = serde_json::from_slice(&std::fs::read(spec)?)?;
            println!(
                "{}",
                output::json_pretty(&image::build_image(&cfg, &req).await?)?
            );
        }
        Command::Pool { command } => match command {
            PoolCommand::Create { spec } => {
                let spec: fluxvm_core::model::PoolSpec =
                    serde_json::from_slice(&std::fs::read(spec)?)?;
                let name = spec.name.clone();
                m.create_pool(spec).await?;
                // This CLI process exits right after printing — wait for a
                // real backfill here rather than relying on the background
                // task create_pool() also fires off, which would otherwise
                // get killed mid-flight along with this process (see
                // VmManager::backfill_pool_sync's doc comment).
                m.backfill_pool_sync(&name).await?;
                println!(
                    "{}",
                    output::json_pretty(&fluxvm_core::model::PoolView::from(
                        m.get_pool(&name).await?
                    ))?
                );
            }
            PoolCommand::List => {
                let items: Vec<_> = m
                    .list_pools()
                    .await
                    .into_iter()
                    .map(fluxvm_core::model::PoolView::from)
                    .collect();
                println!("{}", output::json_pretty(&items)?)
            }
            PoolCommand::Get { name } => println!(
                "{}",
                output::json_pretty(&fluxvm_core::model::PoolView::from(
                    m.get_pool(&name).await?
                ))?
            ),
            PoolCommand::Claim {
                name,
                vm_name,
                ttl_seconds,
            } => {
                let overrides = ClaimOverrides {
                    name: vm_name,
                    ttl_seconds,
                    pod_uid: None,
                };
                // No token/tenant concept for this local CLI -- same
                // untenanted-admin posture every other m.<mutate>()
                // call in this file already has.
                let vm = m.claim_from_pool(&name, overrides, None).await?;
                println!("{}", output::json_pretty(&vm)?);
                // The claim's own background refill would die with this process and leave a half-made VM behind.
                eprintln!("refilling pool {name}...");
                if let Err(e) = m.backfill_pool_sync(&name).await {
                    eprintln!(
                        "warning: the claim succeeded, but pool {name} could not be refilled: {e:#}"
                    );
                }
            }
            PoolCommand::Resize { name, size } => {
                let before = m.get_pool(&name).await?.size;
                m.resize_pool(&name, size).await?;
                if size > before {
                    // Same reasoning as `pool create`'s own call: this
                    // process exits right after printing, which would
                    // otherwise take resize_pool's own background backfill
                    // down with it before the pool actually reaches its
                    // new (larger) size.
                    m.backfill_pool_sync(&name).await?;
                }
                println!(
                    "{}",
                    output::json_pretty(&fluxvm_core::model::PoolView::from(
                        m.get_pool(&name).await?
                    ))?
                );
            }
            PoolCommand::Delete { name } => m.delete_pool(&name).await?,
        },
        Command::Cnp { command } => match command {
            CnpCommand::List => {
                println!("{}", output::json_pretty(&m.list_cnp().await?)?);
            }
            CnpCommand::Get { name } => {
                println!("{}", output::json_pretty(&m.get_cnp(&name).await?)?);
            }
            CnpCommand::Apply { spec } => {
                let raw = std::fs::read_to_string(&spec)?;
                let policy: fluxvm_network::cnp::CiliumNetworkPolicy = serde_json::from_str(&raw)?;
                println!("{}", output::json_pretty(&m.apply_cnp(policy).await?)?);
            }
            CnpCommand::Delete { name } => {
                m.delete_cnp(&name).await?;
                println!("{{\"deleted\":\"ok\"}}");
            }
        },
        Command::Hubble { command } => match command {
            HubbleCommand::Observe {
                output,
                detailed,
                limit,
                verdict,
                protocol,
            } => {
                print_hubble_observe(&m, &output, detailed, limit, &verdict, &protocol).await?;
            }
            HubbleCommand::Flow {
                output,
                limit,
                verdict,
                protocol,
            } => {
                print_hubble_observe(&m, &output, true, limit, &verdict, &protocol).await?;
            }
            HubbleCommand::Endpoints => {
                println!("{}", output::json_pretty(&m.network_endpoints().await?)?);
            }
        },
        Command::Observe => {
            println!("{}", output::json_pretty(&m.network_observe().await?)?);
        }
        Command::Dataplane { command } => match command {
            DataplaneCommand::Health => {
                println!("{}", output::json_pretty(&m.network_health().await?)?);
            }
            DataplaneCommand::Ipcache => {
                println!("{}", output::json_pretty(&m.network_ipcache().await?)?);
            }
            DataplaneCommand::IpamStatus => {
                println!("{}", output::json_pretty(&m.network_ipam_status().await?)?);
            }
            DataplaneCommand::RefreshDns => {
                let n = m.refresh_fqdn_policies().await?;
                println!("{{\"refreshed\":{n}}}");
            }
            DataplaneCommand::MigrationState { id } => {
                println!(
                    "{}",
                    output::json_pretty(&fluxvm_network::migration_state::status(&m.cfg, id)?)?
                );
            }
            DataplaneCommand::MigrationQuiesce { id } => {
                println!(
                    "{}",
                    output::json_pretty(&fluxvm_network::migration_state::quiesce(&m.cfg, id)?)?
                );
            }
            DataplaneCommand::MigrationExport { id, output } => {
                let snapshot = fluxvm_network::migration_state::export_snapshot(&m.cfg, id)?;
                let encoded = serde_json::to_vec_pretty(&snapshot)?;
                if let Some(path) = output {
                    std::fs::write(path, &encoded)?;
                } else {
                    println!("{}", String::from_utf8(encoded)?);
                }
            }
            DataplaneCommand::MigrationRestore { id, input } => {
                let snapshot: fluxvm_network::migration_state::VmNetworkStateSnapshot =
                    serde_json::from_slice(&std::fs::read(input)?)?;
                println!(
                    "{}",
                    output::json_pretty(&fluxvm_network::migration_state::restore_snapshot(
                        &m.cfg, id, &snapshot
                    )?)?
                );
            }
            DataplaneCommand::MigrationResume { id } => {
                println!(
                    "{}",
                    output::json_pretty(&fluxvm_network::migration_state::resume(&m.cfg, id)?)?
                );
            }
        },
        Command::Identity { command } => match command {
            IdentityCommand::List => {
                println!("{}", output::json_pretty(&m.list_identities().await?)?);
            }
        },
        Command::Network { command } => match command {
            NetworkCommand::Policy { id } => {
                println!("{}", output::json_pretty(&m.network_policy(id).await?)?);
            }
            NetworkCommand::SetPolicy { id, spec } => {
                let policy: fluxvm_network::dataplane::VmNetworkPolicy =
                    serde_json::from_slice(&std::fs::read(spec)?)?;
                println!(
                    "{}",
                    output::json_pretty(&m.set_network_policy(id, policy).await?)?
                );
            }
            NetworkCommand::Egress { id } => {
                println!("{}", output::json_pretty(&m.qemu_egress(id).await?)?);
            }
            NetworkCommand::EgressSet {
                id,
                mode,
                allow,
                spec,
            } => {
                let policy = match spec {
                    Some(path) => serde_json::from_slice(&std::fs::read(path)?)?,
                    None => fluxvm_network::qemu_egress::config_default(&mode, &allow)?,
                };
                println!(
                    "{}",
                    output::json_pretty(&m.set_qemu_egress(id, policy).await?)?
                );
            }
            NetworkCommand::EgressClear { id } => {
                println!("{}", output::json_pretty(&m.clear_qemu_egress(id).await?)?);
            }
            NetworkCommand::EgressObserved { id } => {
                println!(
                    "{}",
                    output::json_pretty(&m.qemu_egress_observed(id).await?)?
                );
            }
            NetworkCommand::EgressSuggest { id, apply } => {
                let flows = m.qemu_egress_observed(id).await?;
                let rules = fluxvm_network::qemu_egress::suggest(&flows);
                if apply {
                    let current = m.qemu_egress(id).await?;
                    let mut policy: fluxvm_network::qemu_egress::QemuEgressPolicy =
                        serde_json::from_value(current["policy"].clone()).unwrap_or_default();
                    for r in &rules {
                        if !policy.rules.contains(r) {
                            policy.rules.push(r.clone());
                        }
                    }
                    policy.mode = fluxvm_network::qemu_egress::EgressMode::Allowlist;
                    m.set_qemu_egress(id, policy).await?;
                }
                println!("{}", output::json_pretty(&rules)?);
            }
            NetworkCommand::EgressDefaults => {
                // Where the node default applies, print the policy itself (it round-trips into `--spec`).
                if m.egress_node_enforced().await.available {
                    println!("{}", output::json_pretty(&m.qemu_egress_defaults().await?)?);
                } else {
                    println!(
                        "{}",
                        output::json_pretty(&m.qemu_egress_defaults_report().await?)?
                    );
                }
            }
            NetworkCommand::EgressSetDefaults {
                mode,
                allow,
                apply_running,
            } => {
                let policy = fluxvm_network::qemu_egress::config_default(&mode, &allow)?;
                println!(
                    "{}",
                    output::json_pretty(&m.set_qemu_egress_defaults(policy, apply_running).await?)?
                );
            }
            NetworkCommand::Effective { id } => {
                println!("{}", output::json_pretty(&m.network_effective(id).await?)?);
            }
            NetworkCommand::Status { id } => {
                println!("{}", output::json_pretty(&m.network_status(id).await?)?);
            }
            NetworkCommand::Stats { id } => {
                println!("{}", output::json_pretty(&m.network_stats(id).await?)?);
            }
            NetworkCommand::Flows { id, limit } => {
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({
                        "items": m.network_flows(id, limit).await?
                    }))?
                );
            }
        },
        Command::Group { command } => match command {
            GroupCommand::List => {
                println!("{}", output::json_pretty(&m.list_network_groups().await?)?);
            }
            GroupCommand::Get { name } => {
                println!(
                    "{}",
                    output::json_pretty(&m.get_network_group(&name).await?)?
                );
            }
            GroupCommand::Set {
                name,
                label,
                allow_cidr,
                deny_cidr,
                allow_port,
                default_allow,
                allow_icmp,
                priority,
                description,
                max_egress_mbps,
                max_egress_pps,
            } => {
                let group = fluxvm_network::groups::SecurityGroup {
                    name,
                    labels: label,
                    policy: fluxvm_network::dataplane::VmNetworkPolicy {
                        default_allow: default_allow.unwrap_or(true),
                        allow_cidrs: allow_cidr,
                        deny_cidrs: deny_cidr,
                        allow_ports: allow_port,
                        allow_icmp,
                        max_egress_mbps,
                        max_egress_pps,
                        ..Default::default()
                    },
                    identity: 0,
                    priority: priority.unwrap_or(100),
                    description: description.unwrap_or_default(),
                };
                println!(
                    "{}",
                    output::json_pretty(&m.upsert_network_group(group).await?)?
                );
            }
            GroupCommand::Delete { name } => {
                m.delete_network_group(&name).await?;
                println!("{{\"deleted\":\"ok\"}}");
            }
        },
        Command::Vznet {
            command: VznetCommand::Ls { json },
        } => print_vznets(&serde_json::to_value(m.vznets(None).await)?, json)?,
        Command::VmImage { command } => run_vm_image(command).await?,
        // Whatever is left of `mac` here asks a daemon, and none was named.
        Command::Mac { .. } => anyhow::bail!(mac_local::needs_daemon(&cfg)),
        Command::Image { command } => {
            run_image(command, format, Some(cfg.state_dir.clone())).await?
        }
        Command::Oci { command } => {
            let out = match command {
                OciCommand::Pull { image, platform } => {
                    serde_json::to_value(m.oci_pull(&image, platform.as_deref()).await?)?
                }
                OciCommand::Load { file } => serde_json::to_value(m.oci_load(file).await?)?,
                OciCommand::Ls => serde_json::to_value(m.oci_list()?)?,
                OciCommand::Rm { image } => serde_json::json!({"removed": m.oci_remove(&image)?}),
                OciCommand::Prune => serde_json::to_value(m.oci_prune().await?)?,
            };
            println!("{}", output::json_pretty(&out)?);
        }
        Command::Catalog { command } => match command {
            CatalogCommand::Keygen => {
                let (private_b64, public_b64) = image::catalog::generate_keypair();
                println!(
                    "private key (keep secret, use with `catalog sign --key`):\n  {private_b64}"
                );
                println!(
                    "public key -- add as [[catalog.trusted_signers]] with a name:\n  [[catalog.trusted_signers]]\n  name = \"CHANGE_ME\"\n  public_key = \"{public_b64}\""
                );
            }
            CatalogCommand::Sign {
                key,
                name,
                source,
                sha256,
                format,
                distro,
                version,
                arch,
                build_pipeline,
                build_run_id,
                build_commit,
                catalog_file,
            } => {
                let entry = image::catalog::sign_entry(
                    &key,
                    name,
                    source,
                    sha256,
                    format,
                    distro,
                    version,
                    arch,
                    build_pipeline,
                    build_run_id,
                    build_commit,
                )?;
                match catalog_file {
                    Some(path) => {
                        let mut entries: Vec<image::catalog::CatalogEntry> = if path.exists() {
                            serde_json::from_slice(&std::fs::read(&path)?)?
                        } else {
                            Vec::new()
                        };
                        entries.retain(|e| e.name != entry.name);
                        entries.push(entry);
                        std::fs::write(&path, serde_json::to_vec_pretty(&entries)?)?;
                        println!("{}", output::json_pretty(&entries)?);
                    }
                    None => println!("{}", output::json_pretty(&entry)?),
                }
            }
            CatalogCommand::List => {
                println!(
                    "{}",
                    output::json_pretty(&image::catalog::list_with_verification(&cfg)?)?
                );
            }
            CatalogCommand::Add {
                name,
                source,
                format,
            } => {
                println!(
                    "{}",
                    output::json_pretty(&m.add_catalog_entry(name, source, format).await?)?
                );
            }
            CatalogCommand::Remove { name } => {
                m.remove_catalog_entry(&name).await?;
                println!("{}", serde_json::json!({"removed": name}));
            }
            CatalogCommand::Rename { name, new_name } => {
                println!(
                    "{}",
                    output::json_pretty(&m.rename_catalog_entry(&name, &new_name).await?)?
                );
            }
            CatalogCommand::Clone { name, target_name } => {
                println!(
                    "{}",
                    output::json_pretty(&m.clone_catalog_entry(&name, &target_name).await?)?
                );
            }
            CatalogCommand::Export { name, dest } => {
                m.export_catalog_entry(&name, &dest).await?;
                println!("{}", serde_json::json!({"exported": dest}));
            }
            CatalogCommand::Lock { name } => {
                println!(
                    "{}",
                    output::json_pretty(&m.set_catalog_read_only(&name, true).await?)?
                );
            }
            CatalogCommand::Unlock { name } => {
                println!(
                    "{}",
                    output::json_pretty(&m.set_catalog_read_only(&name, false).await?)?
                );
            }
            CatalogCommand::Clean => {
                let removed = m.clean_catalog_downloads().await?;
                println!(
                    "{}",
                    output::json_pretty(&serde_json::json!({"removed": removed}))?
                );
            }
        },
        Command::ListImages => {
            output::print_list(
                format,
                &image::catalog::list_with_verification(&cfg)?,
                output::IMAGE_COLUMNS,
            )?;
        }
        Command::ImageStatus { name } => {
            println!(
                "{}",
                output::json_pretty(&m.get_catalog_entry(&name).await?)?
            );
        }
        Command::Clone { name, new_name } => {
            println!(
                "{}",
                output::json_pretty(&m.clone_catalog_entry(&name, &new_name).await?)?
            );
        }
        Command::Rename { name, new_name } => {
            println!(
                "{}",
                output::json_pretty(&m.rename_catalog_entry(&name, &new_name).await?)?
            );
        }
        Command::ReadOnly { name, off } => {
            println!(
                "{}",
                output::json_pretty(&m.set_catalog_read_only(&name, !off).await?)?
            );
        }
        Command::Remove { name } => {
            m.remove_catalog_entry(&name).await?;
            println!("{{\"ok\":true}}");
        }
        Command::Clean => {
            let removed = m.clean_catalog_downloads().await?;
            println!(
                "{}",
                output::json_pretty(&serde_json::json!({"removed": removed}))?
            );
        }
        Command::PullRaw {
            name,
            source,
            format,
        }
        | Command::ImportRaw {
            name,
            source,
            format,
        } => {
            println!(
                "{}",
                output::json_pretty(&m.add_catalog_entry(name, source, format).await?)?
            );
        }
        Command::ExportRaw { name, dest } => {
            m.export_catalog_entry(&name, &dest).await?;
            println!("{}", serde_json::json!({"exported": dest}));
        }
        Command::PullTar { .. }
        | Command::ImportTar { .. }
        | Command::ImportFs { .. }
        | Command::ExportTar { .. } => {
            anyhow::bail!(
                "tar/fs image transport is not supported; use pull-raw / import-raw / export-raw \
                 (qcow2 or raw disk images)"
            );
        }
        Command::ListTransfers => {
            println!("{{\"items\":[]}}");
        }
        Command::CancelTransfer { .. } => {
            anyhow::bail!(
                "no async image transfers to cancel (catalog pulls/imports are synchronous)"
            );
        }
        Command::Edit { .. } => {
            anyhow::bail!(
                "edit is not applicable; use `resources`/`set-limit` for cgroup limits, \
                 or recreate from an updated JSON spec"
            );
        }
        Command::Fleet { .. } => unreachable!("handled before the local manager is built"),
        Command::Instancetype { .. }
        | Command::Preference { .. }
        | Command::BackupVerify { .. } => {
            unreachable!("handled before the local manager is built")
        }
    }
    Ok(())
}

async fn build_mtls_config(
    cert: &Path,
    key: &Path,
    client_ca: &Path,
) -> Result<axum_server::tls_rustls::RustlsConfig> {
    use rustls::pki_types::CertificateDer;
    use rustls::server::WebPkiClientVerifier;
    use rustls::{RootCertStore, ServerConfig};
    use std::fs::File;
    use std::io::BufReader;
    use std::sync::Arc;

    let mut cert_reader = BufReader::new(File::open(cert).context("open TLS cert")?);
    let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
        .collect::<Result<Vec<_>, _>>()
        .context("parse TLS cert PEM")?;
    let mut key_reader = BufReader::new(File::open(key).context("open TLS key")?);
    let key = rustls_pemfile::private_key(&mut key_reader)
        .context("parse TLS key PEM")?
        .ok_or_else(|| anyhow::anyhow!("TLS key PEM contained no private key"))?;

    let mut roots = RootCertStore::empty();
    let mut ca_reader = BufReader::new(File::open(client_ca).context("open client CA")?);
    for cert in rustls_pemfile::certs(&mut ca_reader) {
        roots
            .add(cert.context("parse client CA cert")?)
            .context("add client CA to trust store")?;
    }
    let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
        .build()
        .context("build client cert verifier")?;

    let mut config = ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(certs, key)
        .context("build rustls ServerConfig")?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    Ok(axum_server::tls_rustls::RustlsConfig::from_config(
        Arc::new(config),
    ))
}

async fn print_hubble_observe(
    m: &VmManager,
    output: &str,
    detailed: bool,
    limit: usize,
    verdict: &str,
    protocol: &str,
) -> Result<()> {
    use fluxvm_network::packetflow::{FlowOutput, filter_views, render_flows};
    let mut views = m.hubble_observe_views(limit).await?;
    views = filter_views(views, Some(verdict), Some(protocol));
    let mode = if std::env::var("NO_COLOR")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
        && output.eq_ignore_ascii_case("color")
    {
        FlowOutput::Plain
    } else {
        FlowOutput::parse(output)
    };
    print!("{}", render_flows(&views, mode, detailed));
    Ok(())
}

/// `fluxctl docker …` for any daemon connection (local state dir or `--server`).
async fn docker_command<A: run::VmApi>(api: &A, command: DockerCommand) -> Result<()> {
    match command {
        DockerCommand::Forward(args) => return docker_host::exec_cli(None, &args),
        DockerCommand::Cli { socket, args } => {
            return docker_host::exec_cli(socket.as_deref(), &args);
        }
        DockerCommand::Up(a) => {
            let o = a.options();
            let socket = docker_host::up(api, &o).await?;
            println!("{}", docker_host::env_line(&socket));
        }
        DockerCommand::Status(a) => {
            println!(
                "{}",
                output::json_pretty(&docker_host::status(api, &a.options()).await?)?
            );
        }
        DockerCommand::Env(a) => {
            let o = a.options();
            println!(
                "{}",
                docker_host::env_line(
                    &o.socket.clone().unwrap_or_else(docker_host::default_socket)
                )
            );
        }
        DockerCommand::Down { engine, purge } => {
            docker_host::down(api, &engine.options(), purge).await?
        }
        DockerCommand::Supervise { engine, every } => {
            docker_host::supervise(
                api,
                &engine.options(),
                std::time::Duration::from_secs(every.max(5)),
            )
            .await?;
        }
        DockerCommand::Context { command } => docker_context_cmd::run(command)?,
        DockerCommand::Builds(a) => docker_builds_cmd::run(a)?,
        DockerCommand::Agent { command } => match command {
            DockerAgentCommand::Install(a) => {
                let plist = docker_host::agent_install(&a.options())?;
                println!(
                    "{}",
                    serde_json::json!({"ok": true, "plist": plist, "label": docker_host::AGENT_LABEL})
                );
            }
            DockerAgentCommand::Uninstall => {
                println!(
                    "{}",
                    serde_json::json!({"ok": true, "removed": docker_host::agent_uninstall()?})
                );
            }
            DockerAgentCommand::Status => {
                println!("{}", output::json_pretty(&docker_host::agent_status()?)?);
            }
        },
    }
    Ok(())
}

/// `fluxctl up` as the new-user setup. Looking (`--dry-run`) must work even when the state directory cannot be opened,
/// so it falls back to asking the daemon; changing things needs the manager like every other command that creates VMs.
async fn up_setup(a: &up::UpArgs, cfg: &Config, token: Option<String>) -> Result<i32> {
    match manager(cfg.clone()).await {
        Ok(m) => Box::pin(up_command(&run::Local(&m), a, &cfg.listen, &cfg.state_dir)).await,
        Err(_) if a.dry_run => {
            let r = remote::Remote::new(&cfg.listen, token);
            Box::pin(up_command(&r, a, &cfg.listen, &cfg.state_dir)).await
        }
        Err(e) => Err(e.context(format!(
            "cannot open FluxVM's state directory {}. Next: `fluxctl up --dry-run` shows the plan without it, `fluxctl doctor` names the cause, or run `sudo fluxctl up` when the directory belongs to root",
            cfg.state_dir.display()
        ))),
    }
}

/// `fluxctl up` is the new-user setup, not a stack, when there is no stack to bring up: no SERVICES, no `--fleet`, and the
/// stack file (default `fluxvm.toml`) does not exist.
fn up_is_setup(file: &std::path::Path, services: &[String], fleet: &StackFleet) -> bool {
    services.is_empty() && fleet.fleet.is_none() && !file.exists()
}

/// `fluxctl up` for any daemon connection.
async fn up_command<A: run::VmApi>(
    api: &A,
    a: &up::UpArgs,
    listen: &str,
    state_dir: &std::path::Path,
) -> Result<i32> {
    let steps = up::RealSteps {
        api,
        listen: listen.to_owned(),
        state_dir: state_dir.to_owned(),
    };
    up::run(&steps, a, &mut std::io::stdout(), &mut up::ask_on_terminal).await
}

/// `fluxctl kube …` for any daemon connection (local state dir or `--server`).
async fn kube_command<A: run::VmApi>(api: &A, command: KubeCommand) -> Result<()> {
    match command {
        KubeCommand::Up(a) => {
            let kubeconfig = kube_host::up(api, &a.options()?).await?;
            println!("{}", kube_host::env_line(&kubeconfig));
        }
        KubeCommand::Status(a) => {
            println!(
                "{}",
                output::json_pretty(&kube_host::status(api, &a.options()?).await?)?
            );
        }
        KubeCommand::Explain { cluster, json } => {
            kube_explain::run(api, &cluster.options()?, json).await?;
        }
        KubeCommand::Reach { cluster, json, lan } => {
            kube_connect::run(api, &cluster.options()?, json, lan).await?;
        }
        KubeCommand::Resolver {
            command: KubeResolverCommand::Install { cluster, confirm },
        } => kube_resolver::install(api, &cluster.options()?, &confirm).await?,
        KubeCommand::Drain(_)
        | KubeCommand::Uncordon(_)
        | KubeCommand::Lan { .. }
        | KubeCommand::Resolver { .. } => unreachable!("run before the daemon is needed"),
        KubeCommand::Env(a) => {
            let o = a.options()?;
            let kubeconfig = match &o.kubeconfig {
                Some(p) => p.clone(),
                None => std::path::PathBuf::from(std::env::var("HOME").context("HOME is not set")?)
                    .join(".kube")
                    .join(format!("fluxvm-{}.yaml", o.name)),
            };
            println!("{}", kube_host::env_line(&kubeconfig));
        }
        KubeCommand::Checkpoint { cluster, label } => {
            println!(
                "{}",
                kube_checkpoint::checkpoint(api, &cluster.options()?, &label).await?
            );
        }
        KubeCommand::Restore {
            cluster,
            label,
            latest,
            k3s_cluster,
            yes,
            json,
        } => {
            if latest || label.as_deref().is_some_and(kube_backups::is_backup_arg) {
                kube_backups::cmd_restore(
                    api,
                    label.as_deref(),
                    latest,
                    k3s_cluster.as_deref(),
                    yes,
                    json,
                )
                .await?;
            } else {
                let label = label.unwrap_or_default();
                println!(
                    "{}",
                    kube_checkpoint::restore(api, &cluster.options()?, &label).await?
                );
            }
        }
        KubeCommand::Backup(a) => {
            let json = a.json;
            kube_backups::cmd_backup(api, a, json).await?;
        }
        KubeCommand::Backups { .. } => unreachable!("listed before the daemon is needed"),
        KubeCommand::Ops(_) => unreachable!("run before the daemon is needed"),
        KubeCommand::Lifecycle(cmd) => kube_upgrade::run(api, cmd).await?,
        KubeCommand::Checkpoints { cluster } => {
            println!(
                "{}",
                output::json_pretty(&kube_checkpoint::list(api, &cluster.options()?).await?)?
            );
        }
        KubeCommand::Try {
            cluster,
            keep,
            command,
        } => {
            let code = kube_checkpoint::try_run(api, &cluster.options()?, &command, keep).await?;
            if code != 0 {
                std::process::exit(code);
            }
        }
        KubeCommand::Bisect {
            cluster,
            stay,
            command,
        } => {
            println!(
                "{}",
                kube_checkpoint::bisect(api, &cluster.options()?, &command, stay).await?
            );
        }
        KubeCommand::Golden { cluster } => {
            println!(
                "{}",
                kube_checkpoint::golden(api, &cluster.options()?).await?
            );
        }
        KubeCommand::Reset { cluster } => {
            println!(
                "{}",
                kube_checkpoint::reset(api, &cluster.options()?).await?
            );
        }
        KubeCommand::Matrix {
            cluster,
            runs,
            command,
        } => {
            let (summary, ok) =
                kube_checkpoint::matrix(api, &cluster.options()?, runs, &command).await?;
            println!("{summary}");
            if !ok {
                std::process::exit(1);
            }
        }
        KubeCommand::Chaos {
            cluster,
            scenario,
            hold,
            check,
            no_restore,
        } => {
            let (report, ok) = kube_chaos::run(
                api,
                &cluster.options()?,
                scenario,
                hold,
                check.as_deref(),
                no_restore,
            )
            .await?;
            println!("{report}");
            if !ok {
                std::process::exit(1);
            }
        }
        KubeCommand::Add { cluster, app } => {
            print!("{}", kube_apps::add(api, &cluster.options()?, app).await?);
        }
        KubeCommand::Remove {
            cluster,
            app,
            delete_data,
        } => {
            println!(
                "{}",
                kube_apps::remove(api, &cluster.options()?, app, delete_data).await?
            );
        }
        KubeCommand::Kairon(a) => {
            let code = kube_kairon::run(a).await?;
            if code != 0 {
                std::process::exit(code);
            }
        }
        KubeCommand::Forward {
            cluster,
            service,
            namespace,
            port,
            service_port,
            local,
            remove,
            list,
        } => {
            let local = local.or(port);
            let o = cluster.options()?;
            let text = match (list, service) {
                (true, _) => kube_forward::list(api, &o).await?,
                (false, Some(s)) if remove => kube_forward::remove(api, &o, &s, &namespace).await?,
                (false, Some(s)) => {
                    kube_forward::forward(api, &o, &s, &namespace, service_port, local).await?
                }
                (false, None) => unreachable!("clap requires a service unless --list"),
            };
            println!("{text}");
        }
        KubeCommand::DbBackup { cluster, app, file } => {
            println!(
                "{}",
                kube_backup::backup(api, &cluster.options()?, app, file.as_deref()).await?
            );
        }
        KubeCommand::DbRestore { cluster, app, file } => {
            println!(
                "{}",
                kube_backup::restore(api, &cluster.options()?, app, &file).await?
            );
        }
        KubeCommand::Connect { cluster, app } => {
            let code = kube_apps::connect(api, &cluster.options()?, app).await?;
            if code != 0 {
                std::process::exit(code);
            }
        }
        KubeCommand::Open { cluster, service } => {
            let o = cluster.options()?;
            let services = kube_host::published_services(api, &o).await?;
            let url = kube_apps::pick_url(&services, &service, kube_host::names_are_served())?;
            println!("{url}");
            if std::env::var_os("FLUXVM_NO_OPEN").is_none() {
                let _ = std::process::Command::new("open").arg(&url).status();
            }
        }
        KubeCommand::Dev {
            cluster,
            app_image,
            deployment,
            namespace,
            dir,
            build,
            once,
        } => {
            kube_dev::run(
                api,
                &cluster.options()?,
                &kube_dev::Dev {
                    image: &app_image,
                    deployment: &deployment,
                    namespace: &namespace,
                    dir: &dir,
                    build: build.as_deref(),
                    once,
                },
            )
            .await?;
        }
        KubeCommand::Sync {
            cluster,
            target,
            namespace,
            container,
            dir,
            to,
            then,
            once,
        } => {
            kube_sync::run(
                api,
                &cluster.options()?,
                &kube_sync::Sync {
                    target: &target,
                    namespace: &namespace,
                    container: container.as_deref(),
                    dir: &dir,
                    to: &to,
                    then: then.as_deref(),
                    once,
                },
            )
            .await?;
        }
        KubeCommand::Menubar { cluster, plugin } => {
            let o = cluster.options()?;
            let bin = std::env::current_exe()?.display().to_string();
            if plugin {
                print!("{}", kube_menubar::plugin_script(&bin, &o.name));
            } else {
                // A daemon that is down is a state to show, not an error to print into the menu bar.
                match kube_ps::gather(api, &o).await {
                    Ok(s) => print!("{}", kube_menubar::render(&s, &bin)),
                    Err(e) => println!("⎈ ?\n---\n{}", e.to_string().replace(['|', '\n'], " ")),
                }
            }
        }
        KubeCommand::Pin { cluster, all } => {
            let pins = kube_pin::run(api, &cluster.options()?, all).await?;
            if pins.is_empty() {
                eprintln!("no pulled images yet");
            }
            for p in pins {
                println!("{p}");
            }
        }
        KubeCommand::Cp {
            cluster,
            src,
            dst,
            namespace,
            container,
        } => {
            println!(
                "{}",
                kube_cp::run(
                    api,
                    &cluster.options()?,
                    &src,
                    &dst,
                    &namespace,
                    container.as_deref()
                )
                .await?
            );
        }
        KubeCommand::Logs {
            cluster,
            target,
            namespace,
            container,
            since,
            tail,
            follow,
            previous,
            timestamps,
        } => {
            kube_logs::run(
                api,
                &cluster.options()?,
                &kube_logs::Logs {
                    target: &target,
                    namespace: &namespace,
                    container: container.as_deref(),
                    since: since.as_deref(),
                    tail: Some(tail),
                    follow,
                    previous,
                    timestamps,
                },
            )
            .await?;
        }
        KubeCommand::Prompt { .. } | KubeCommand::App(_) => {
            unreachable!("handled before the daemon is opened")
        }
        KubeCommand::Addons { .. } => unreachable!("handled before the daemon is opened"),
        KubeCommand::Share {
            cluster,
            service,
            port,
            minutes,
        } => {
            kube_lan::require_macos(std::env::consts::OS, "kube share")?;
            kube_share::run(api, &cluster.options()?, &service, port, minutes).await?;
        }
        KubeCommand::Diff { cluster, a, b } => {
            println!(
                "{}",
                kube_diff::run(api, &cluster.options()?, a.as_deref(), b.as_deref()).await?
            );
        }
        KubeCommand::Trim { cluster } => {
            println!("{}", kube_trim::run(api, &cluster.options()?).await?);
        }
        KubeCommand::Timeline { cluster } => {
            println!("{}", kube_diff::timeline(api, &cluster.options()?).await?);
        }
        KubeCommand::Git { command } => match command {
            KubeGitCommand::Hook { cluster } => kube_git::hook(api, &cluster.options()?).await?,
            KubeGitCommand::Status { cluster } => {
                println!("{}", kube_git::status(api, &cluster.options()?).await?)
            }
            KubeGitCommand::Install { .. } | KubeGitCommand::Uninstall => {
                unreachable!("handled before the daemon is opened")
            }
        },
        KubeCommand::Host {
            cluster,
            service,
            port,
            namespace,
            remove,
        } => {
            kube_lan::require_macos(std::env::consts::OS, "kube host")?;
            let o = cluster.options()?;
            if remove {
                println!(
                    "{}",
                    kube_hostsvc::remove(api, &o, &service, &namespace).await?
                );
            } else {
                let port =
                    port.context("give the port on this Mac: fluxctl kube host NAME PORT")?;
                kube_hostsvc::run(api, &o, &service, port, &namespace).await?;
            }
        }
        KubeCommand::Trust { install, simulator } => {
            println!("{}", kube_tls::trust(install, simulator)?);
        }
        KubeCommand::Route {
            cluster,
            install,
            remove,
        } => {
            println!(
                "{}",
                kube_route::run(api, &cluster.options()?, install, remove).await?
            );
        }
        KubeCommand::Start { cluster, file, yes } => {
            kube_project::start(api, cluster.options()?, &file, yes).await?;
        }
        KubeCommand::Ps(cluster) => {
            let snapshot = kube_ps::gather(api, &cluster.options()?).await?;
            print!("{}", kube_ps::render(&snapshot));
        }
        KubeCommand::Doctor { cluster, fix, cis } => {
            let o = cluster.options()?;
            let mut checks = kube_doctor::run(api, &o).await?;
            if cis {
                checks.extend(kube_cis::run_kube(api, &o).await?);
            }
            print!("{}", kube_doctor::render(&checks));
            let plan = kube_doctor::plan(&checks);
            if fix && !plan.is_empty() {
                for line in kube_doctor::apply(api, &o, &plan).await {
                    println!("{line}");
                }
                println!("\nchecking again:");
                checks = kube_doctor::run(api, &o).await?;
                if cis {
                    checks.extend(kube_cis::run_kube(api, &o).await?);
                }
                print!("{}", kube_doctor::render(&checks));
            } else if fix {
                println!("nothing `--fix` can repair");
            }
            if kube_doctor::failed(&checks) {
                std::process::exit(1);
            }
        }
        KubeCommand::Apps { cluster, filter } => {
            let filters = label_filter::parse_all(&filter, kube_app_cmd::FILTER_FIELDS)?;
            print!("{}", kube_apps::list(api, &cluster.options()?).await?);
            let name = cluster.name.clone();
            print!(
                "{}",
                tokio::task::block_in_place(|| kube_app_cmd::apps_section(Some(&name), &filters))
            );
        }
        KubeCommand::Use(cluster) => {
            let o = cluster.options()?;
            kube_host::merge_default_kubeconfig(&o, true)?;
            println!("kubectl now uses the context {:?}", o.name);
        }
        KubeCommand::Undo { cluster } => {
            println!("{}", kube_checkpoint::undo(api, &cluster.options()?).await?);
        }
        KubeCommand::CheckpointRm { cluster, label } => {
            println!(
                "{}",
                kube_checkpoint::remove(api, &cluster.options()?, &label).await?
            );
        }
        KubeCommand::Load {
            cluster,
            images,
            archive,
        } => {
            for line in
                kube_host::load(api, &cluster.options()?, &images, archive.as_deref()).await?
            {
                println!("{line}");
            }
        }
        KubeCommand::Fetch { dir, k3s_version } => {
            let report = kube_host::fetch_offline(&dir, k3s_version.as_deref())?;
            println!("{}", output::json_pretty(&report)?);
        }
        KubeCommand::Down { cluster, purge } => {
            kube_host::down(api, &cluster.options()?, purge).await?
        }
        KubeCommand::Supervise {
            cluster,
            every,
            flags,
        } => {
            flags.check()?;
            kube_host::supervise(
                api,
                &cluster.options()?,
                std::time::Duration::from_secs(every.max(5)),
                !flags.no_auto_publish,
                flags
                    .auto_checkpoint
                    .map(|s| (std::time::Duration::from_secs(s.max(60)), flags.keep_auto)),
                flags.idle_sleep.map(std::time::Duration::from_secs),
                (flags.sleep_on_battery, flags.sleep_on_lid_close),
                !flags.no_names,
                !flags.no_notify,
                &flags.policy()?,
            )
            .await?;
        }
        KubeCommand::InstallGateway { cluster } => {
            kube_host::install_envoy_gateway(api, &cluster.options()?).await?;
        }
        KubeCommand::Sleep { cluster } => {
            println!(
                "{}",
                kube_checkpoint::sleep(api, &cluster.options()?).await?
            );
        }
        KubeCommand::Wake { cluster } => {
            println!("{}", kube_checkpoint::wake(api, &cluster.options()?).await?);
        }
        KubeCommand::Cluster { command } => {
            kube_apple::deprecation_note(&std::env::args().collect::<Vec<_>>());
            kube_apple::run(api, command).await?
        }
        KubeCommand::Services { cluster } => {
            let v = kube_host::services(api, &cluster.options()?).await?;
            println!("{}", output::json_pretty(&v)?);
        }
        KubeCommand::Agent { command } => match command {
            KubeAgentCommand::Install {
                cluster,
                flags,
                launchd,
            } => {
                flags.check()?;
                let plist =
                    kube_host::agent_install(&cluster.options()?, &flags.args(), &launchd.opts()?)?;
                println!(
                    "{}",
                    serde_json::json!({"ok": true, "plist": plist, "label": kube_host::AGENT_LABEL})
                );
            }
            KubeAgentCommand::Uninstall => {
                println!(
                    "{}",
                    serde_json::json!({"ok": true, "removed": kube_host::agent_uninstall()?})
                );
            }
            KubeAgentCommand::Status => {
                println!("{}", output::json_pretty(&kube_host::agent_status()?)?);
            }
            KubeAgentCommand::Node { command } => match command {
                kube_node_agent::NodeAgentCommand::Install(n) => {
                    let plist = kube_node_agent::install(&n)?;
                    println!(
                        "{}",
                        serde_json::json!({"ok": true, "plist": plist, "label": n.label()})
                    );
                }
                kube_node_agent::NodeAgentCommand::Uninstall(n) => println!(
                    "{}",
                    serde_json::json!({"ok": true, "removed": kube_node_agent::uninstall(&n)?})
                ),
                kube_node_agent::NodeAgentCommand::Status(n) => {
                    println!("{}", output::json_pretty(&kube_node_agent::status(&n)?)?)
                }
                kube_node_agent::NodeAgentCommand::Run { node, every } => {
                    kube_node_agent::run(api, &node, std::time::Duration::from_secs(every.max(5)))
                        .await?
                }
            },
        },
    }
    Ok(())
}

#[cfg(test)]
mod dashboard_tests {
    use super::browser_opener;

    #[test]
    fn a_browser_opens_on_a_mac_or_a_linux_desktop_only() {
        assert_eq!(browser_opener(true, false, false), Some("/usr/bin/open"));
        assert_eq!(browser_opener(false, true, false), Some("xdg-open"));
        assert_eq!(browser_opener(false, false, true), Some("xdg-open"));
        // A headless server or an ssh session: just print the URL.
        assert_eq!(browser_opener(false, false, false), None);
    }
}

#[cfg(test)]
mod catalog_cli_tests {
    use super::*;

    /// Every `fluxvm catalog <verb>` subcommand this file added parses into
    /// the field values it's documented to take, and rejects a required
    /// flag/positional being left off — clap wiring bugs (a typo'd `long`
    /// name, a flag that silently became optional) would otherwise only
    /// surface the first time someone actually ran the command by hand.
    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn catalog_list_takes_no_arguments() {
        assert!(matches!(
            parse(&["catalog", "list"]),
            Command::Catalog {
                command: CatalogCommand::List
            }
        ));
    }

    #[test]
    fn catalog_add_parses_name_positional_and_source_format_flags() {
        let Command::Catalog {
            command:
                CatalogCommand::Add {
                    name,
                    source,
                    format,
                },
        } = parse(&[
            "catalog",
            "add",
            "ubuntu-24.04",
            "--source",
            "/var/lib/fluxvm/images/ubuntu.qcow2",
        ])
        else {
            panic!("expected CatalogCommand::Add");
        };
        assert_eq!(name, "ubuntu-24.04");
        assert_eq!(source, "/var/lib/fluxvm/images/ubuntu.qcow2");
        assert_eq!(format, "qcow2", "format must default to qcow2");
    }

    #[test]
    fn catalog_add_requires_source() {
        assert!(Cli::try_parse_from(["fluxvm", "catalog", "add", "ubuntu-24.04"]).is_err());
    }

    #[test]
    fn catalog_sign_parses_optional_build_provenance_flags() {
        let Command::Catalog {
            command:
                CatalogCommand::Sign {
                    key,
                    name,
                    source,
                    sha256,
                    format,
                    distro,
                    version,
                    arch,
                    build_pipeline,
                    build_run_id,
                    build_commit,
                    catalog_file,
                },
        } = parse(&[
            "catalog",
            "sign",
            "--key",
            "base64key",
            "--name",
            "ubuntu-24.04",
            "--source",
            "/var/lib/fluxvm/images/ubuntu.qcow2",
            "--sha256",
            "abc123",
            "--build-pipeline",
            "github-actions/build-images.yml",
            "--build-run-id",
            "42",
            "--build-commit",
            "deadbeef",
        ])
        else {
            panic!("expected CatalogCommand::Sign");
        };
        assert_eq!(key, "base64key");
        assert_eq!(name, "ubuntu-24.04");
        assert_eq!(source, "/var/lib/fluxvm/images/ubuntu.qcow2");
        assert_eq!(sha256, "abc123");
        assert_eq!(format, "qcow2", "format must default to qcow2");
        assert_eq!(distro, None);
        assert_eq!(version, None);
        assert_eq!(arch, None);
        assert_eq!(
            build_pipeline.as_deref(),
            Some("github-actions/build-images.yml")
        );
        assert_eq!(build_run_id.as_deref(), Some("42"));
        assert_eq!(build_commit.as_deref(), Some("deadbeef"));
        assert_eq!(
            catalog_file, None,
            "build provenance flags must stay optional and independent of --catalog-file"
        );
    }

    #[test]
    fn catalog_sign_leaves_build_provenance_unset_when_omitted() {
        let Command::Catalog {
            command:
                CatalogCommand::Sign {
                    build_pipeline,
                    build_run_id,
                    build_commit,
                    ..
                },
        } = parse(&[
            "catalog",
            "sign",
            "--key",
            "base64key",
            "--name",
            "n",
            "--source",
            "s",
            "--sha256",
            "h",
        ])
        else {
            panic!("expected CatalogCommand::Sign");
        };
        assert_eq!(build_pipeline, None);
        assert_eq!(build_run_id, None);
        assert_eq!(build_commit, None);
    }

    #[test]
    fn catalog_remove_parses_name() {
        let Command::Catalog {
            command: CatalogCommand::Remove { name },
        } = parse(&["catalog", "remove", "ubuntu-24.04-qa"])
        else {
            panic!("expected CatalogCommand::Remove");
        };
        assert_eq!(name, "ubuntu-24.04-qa");
    }

    #[test]
    fn catalog_rename_parses_both_positionals() {
        let Command::Catalog {
            command: CatalogCommand::Rename { name, new_name },
        } = parse(&["catalog", "rename", "old-name", "new-name"])
        else {
            panic!("expected CatalogCommand::Rename");
        };
        assert_eq!(name, "old-name");
        assert_eq!(new_name, "new-name");
    }

    #[test]
    fn catalog_clone_parses_both_positionals() {
        let Command::Catalog {
            command: CatalogCommand::Clone { name, target_name },
        } = parse(&["catalog", "clone", "ubuntu-24.04", "ubuntu-24.04-staging"])
        else {
            panic!("expected CatalogCommand::Clone");
        };
        assert_eq!(name, "ubuntu-24.04");
        assert_eq!(target_name, "ubuntu-24.04-staging");
    }

    #[test]
    fn catalog_export_parses_name_and_dest_path() {
        let Command::Catalog {
            command: CatalogCommand::Export { name, dest },
        } = parse(&[
            "catalog",
            "export",
            "ubuntu-24.04",
            "/var/lib/fluxvm/exports/ubuntu-24.04.qcow2",
        ])
        else {
            panic!("expected CatalogCommand::Export");
        };
        assert_eq!(name, "ubuntu-24.04");
        assert_eq!(
            dest,
            PathBuf::from("/var/lib/fluxvm/exports/ubuntu-24.04.qcow2")
        );
    }

    #[test]
    fn catalog_lock_and_unlock_parse_name() {
        let Command::Catalog {
            command: CatalogCommand::Lock { name },
        } = parse(&["catalog", "lock", "ubuntu-24.04"])
        else {
            panic!("expected CatalogCommand::Lock");
        };
        assert_eq!(name, "ubuntu-24.04");

        let Command::Catalog {
            command: CatalogCommand::Unlock { name },
        } = parse(&["catalog", "unlock", "ubuntu-24.04"])
        else {
            panic!("expected CatalogCommand::Unlock");
        };
        assert_eq!(name, "ubuntu-24.04");
    }

    #[test]
    fn catalog_clean_takes_no_arguments() {
        assert!(matches!(
            parse(&["catalog", "clean"]),
            Command::Catalog {
                command: CatalogCommand::Clean
            }
        ));
    }
}

#[cfg(test)]
mod agent_cli_tests {
    use super::*;

    /// `ping`/`copy-to`/`copy-from` parse into the field values documented
    /// above, `mode` stays optional on `copy-to`, and the required
    /// positionals can't be left off — the same clap-wiring-bug class the
    /// sibling `catalog_cli_tests` module guards against for `catalog`.
    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn ping_takes_only_the_vm_id() {
        let id = Uuid::nil();
        let Command::Ping { id: parsed } = parse(&["ping", &id.to_string()]) else {
            panic!("expected Command::Ping");
        };
        assert_eq!(parsed, id);
    }

    #[test]
    fn ping_requires_an_id() {
        assert!(Cli::try_parse_from(["fluxvm", "ping"]).is_err());
    }

    #[test]
    fn copy_to_parses_positionals_and_defaults_mode_to_none() {
        let id = Uuid::nil();
        let Command::CopyTo {
            id: parsed_id,
            local,
            remote,
            mode,
        } = parse(&[
            "copy-to",
            &id.to_string(),
            "/tmp/local-file.txt",
            "/etc/app/config.yaml",
        ])
        else {
            panic!("expected Command::CopyTo");
        };
        assert_eq!(parsed_id, id);
        assert_eq!(local, PathBuf::from("/tmp/local-file.txt"));
        assert_eq!(remote, "/etc/app/config.yaml");
        assert_eq!(
            mode, None,
            "mode must default to None (guest agent's own 0o644 default)"
        );
    }

    #[test]
    fn copy_to_parses_explicit_mode() {
        let id = Uuid::nil();
        let Command::CopyTo { mode, .. } = parse(&[
            "copy-to",
            &id.to_string(),
            "/tmp/key",
            "/etc/app/key",
            "--mode",
            "600",
        ]) else {
            panic!("expected Command::CopyTo");
        };
        assert_eq!(mode, Some(0o600));
    }

    #[test]
    fn file_modes_are_read_as_octal() {
        let id = Uuid::nil().to_string();
        let copy =
            |mode: &str| ["copy-to", &id, "/tmp/a", "/etc/a", "--mode", mode].map(String::from);
        let write = |mode: &str| {
            [
                "sandbox", "fs-write", &id, "--path", "/etc/a", "--local", "/tmp/a", "--mode", mode,
            ]
            .map(String::from)
        };
        for (text, bits) in [
            ("644", 0o644),
            ("0755", 0o755),
            ("0o600", 0o600),
            ("4755", 0o4755),
        ] {
            let Command::CopyTo { mode, .. } = parse(&copy(text).each_ref().map(String::as_str))
            else {
                panic!("expected Command::CopyTo");
            };
            assert_eq!(mode, Some(bits), "{text}");
            let Command::Sandbox {
                command: SandboxCommand::FsWrite { mode, .. },
            } = parse(&write(text).each_ref().map(String::as_str))
            else {
                panic!("expected SandboxCommand::FsWrite");
            };
            assert_eq!(mode, Some(bits), "{text}");
        }
        for bad in ["800", "rw", "17777"] {
            let args = copy(bad);
            let full = std::iter::once("fluxvm").chain(args.iter().map(String::as_str));
            assert!(Cli::try_parse_from(full).is_err(), "{bad}");
        }
    }

    #[test]
    fn copy_to_requires_both_local_and_remote_paths() {
        let id = Uuid::nil().to_string();
        assert!(Cli::try_parse_from(["fluxvm", "copy-to", &id, "/tmp/local-file.txt"]).is_err());
    }

    #[test]
    fn copy_from_parses_positionals_in_remote_then_local_order() {
        let id = Uuid::nil();
        let Command::CopyFrom {
            id: parsed_id,
            remote,
            local,
        } = parse(&[
            "copy-from",
            &id.to_string(),
            "/etc/app/config.yaml",
            "/tmp/local-file.txt",
        ])
        else {
            panic!("expected Command::CopyFrom");
        };
        assert_eq!(parsed_id, id);
        assert_eq!(remote, "/etc/app/config.yaml");
        assert_eq!(local, PathBuf::from("/tmp/local-file.txt"));
    }

    #[test]
    fn copy_from_requires_both_remote_and_local_paths() {
        let id = Uuid::nil().to_string();
        assert!(Cli::try_parse_from(["fluxvm", "copy-from", &id, "/etc/app/config.yaml"]).is_err());
    }

    /// `read_local_file_for_copy_to` is what stands between a caller and a
    /// wasted base64-encode + vsock round trip for content the guest
    /// agent's own `put_file` would reject anyway — proves the cap is
    /// actually enforced client-side, not just documented.
    #[test]
    fn read_local_file_for_copy_to_rejects_oversized_files() {
        let dir = std::env::temp_dir().join(format!(
            "fluxctl-copy-to-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oversized.bin");
        // One byte past the limit is enough to prove the boundary check —
        // no need to actually write 64MB+1 to disk to exercise it.
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = std::fs::File::create(&path).unwrap();
            f.seek(SeekFrom::Start(
                fluxvm_guest_protocol::MAX_FILE_TRANSFER_BYTES as u64,
            ))
            .unwrap();
            f.write_all(b"x").unwrap();
        }

        let err = read_local_file_for_copy_to(&path).unwrap_err();
        assert!(
            err.to_string().contains("exceeds"),
            "unexpected error: {err}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_local_file_for_copy_to_accepts_files_within_the_limit() {
        let dir = std::env::temp_dir().join(format!(
            "fluxctl-copy-to-test-ok-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("small.txt");
        std::fs::write(&path, b"hello world").unwrap();

        let bytes = read_local_file_for_copy_to(&path).unwrap();
        assert_eq!(bytes, b"hello world");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `write_copy_from_response` round-trips base64 content back to real
    /// bytes on disk and restores the guest-reported Unix mode — the two
    /// things `get_file`'s REST/CLI callers actually rely on, not just that
    /// the base64 decodes.
    #[cfg(unix)]
    #[test]
    fn write_copy_from_response_restores_content_and_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "fluxctl-copy-from-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("restored.txt");

        let n = write_copy_from_response(&path, &B64.encode(b"secret content"), 0o600).unwrap();
        assert_eq!(n, "secret content".len());
        assert_eq!(std::fs::read(&path).unwrap(), b"secret content");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_copy_from_response_rejects_invalid_base64() {
        let dir = std::env::temp_dir().join(format!(
            "fluxctl-copy-from-test-bad-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("never-written.txt");

        assert!(write_copy_from_response(&path, "not-valid-base64!!!", 0o644).is_err());
        assert!(!path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod vz_display_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn display_resize_parses_with_defaults() {
        let id = Uuid::nil().to_string();
        let Command::Vz {
            command:
                VzCommand::Display {
                    command:
                        VzDisplayCommand::Resize {
                            width,
                            height,
                            display,
                            ppi,
                            ..
                        },
                },
        } = parse(&[
            "vz", "display", "resize", &id, "--width", "1920", "--height", "1080",
        ])
        else {
            panic!("expected vz display resize");
        };
        assert_eq!((width, height, display, ppi), (1920, 1080, 0, None));
    }

    #[test]
    fn display_resize_requires_a_size() {
        let id = Uuid::nil().to_string();
        assert!(Cli::try_parse_from(["fluxvm", "vz", "display", "resize", &id]).is_err());
        assert!(
            Cli::try_parse_from(["fluxvm", "vz", "display", "resize", &id, "--width", "1920"])
                .is_err()
        );
    }

    #[test]
    fn display_body_omits_unset_ppi() {
        assert_eq!(
            vz_display_body(1920, 1080, 0, None),
            serde_json::json!({"width": 1920, "height": 1080, "display": 0})
        );
        assert_eq!(vz_display_body(2560, 1600, 1, Some(220))["ppi"], 220);
    }
}

#[cfg(test)]
mod vz_attestation_cli_tests {
    use super::*;

    fn signed_doc() -> (serde_json::Value, String) {
        use fluxvm_apple::attest;
        let dir = tempfile::tempdir().unwrap();
        let key = attest::load_or_create_host_key(dir.path()).unwrap();
        let manifest: attest::Manifest = serde_json::from_value(serde_json::json!({
            "version": 1, "claim": "host-asserted: test", "vm_id": "vm", "issued_at_unix": 1,
            "kernel": null, "initrd": null, "cmdline_sha256": null,
            "root_disk": {"path": "/r", "size": 1, "mtime_unix": null, "digest": "00"},
            "runner": {"path": "/x", "size": 1, "mtime_unix": null, "digest": "11"},
            "apple_spec_sha256": "22",
        }))
        .unwrap();
        let att = attest::sign(&manifest, &key).unwrap();
        let pk = att.public_key.clone();
        (
            serde_json::json!({"public_key": pk, "attestation": att}),
            pk,
        )
    }

    #[test]
    fn verify_parses() {
        let id = Uuid::nil().to_string();
        assert!(matches!(
            Cli::try_parse_from(["fluxvm", "vz", "attestation", "verify", "--vm", &id])
                .unwrap()
                .command,
            Command::Vz {
                command: VzCommand::Attestation {
                    command: VzAttestationCommand::Verify {
                        trusted_key: None,
                        ..
                    }
                }
            }
        ));
        assert!(Cli::try_parse_from(["fluxvm", "vz", "attestation", "verify"]).is_err());
    }

    #[test]
    fn verifies_against_served_and_trusted_keys() {
        let (doc, pk) = signed_doc();
        let out = vz_attestation_verify(&doc, None).unwrap();
        assert_eq!(out["verified"], true);
        assert_eq!(out["key_source"], "host-served");
        assert!(out["warning"].is_string());
        assert_eq!(out["manifest"]["vm_id"], "vm");
        let out = vz_attestation_verify(&doc, Some(&pk)).unwrap();
        assert_eq!(out["key_source"], "trusted-key");
        assert!(out.get("warning").is_none() && out.get("note").is_none());
    }

    #[test]
    fn a_different_trusted_key_or_edit_fails() {
        let (mut doc, _) = signed_doc();
        let other = "07".repeat(32);
        assert!(vz_attestation_verify(&doc, Some(&other)).is_err());
        let p = doc["attestation"]["payload"]
            .as_str()
            .unwrap()
            .replace("\"vm\"", "\"vm2\"");
        doc["attestation"]["payload"] = p.into();
        assert!(vz_attestation_verify(&doc, None).is_err());
        assert!(vz_attestation_verify(&serde_json::json!({}), None).is_err());
    }
}

#[cfg(test)]
mod freeze_cli_tests {
    use super::*;

    /// `freeze`/`thaw`/`frozen` all take a single VM-id positional and
    /// nothing else — proves the clap wiring actually produces the three
    /// distinct variants (not, say, all three silently parsing into the
    /// same one) and that the id can't be left off, the same clap-wiring-bug
    /// class `catalog_cli_tests`/`agent_cli_tests` guard against elsewhere
    /// in this file.
    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn freeze_takes_only_the_vm_id() {
        let id = Uuid::nil();
        let Command::Freeze { id: parsed } = parse(&["freeze", &id.to_string()]) else {
            panic!("expected Command::Freeze");
        };
        assert_eq!(parsed, id);
    }

    #[test]
    fn freeze_requires_an_id() {
        assert!(Cli::try_parse_from(["fluxvm", "freeze"]).is_err());
    }

    #[test]
    fn thaw_takes_only_the_vm_id() {
        let id = Uuid::nil();
        let Command::Thaw { id: parsed } = parse(&["thaw", &id.to_string()]) else {
            panic!("expected Command::Thaw");
        };
        assert_eq!(parsed, id);
    }

    #[test]
    fn thaw_requires_an_id() {
        assert!(Cli::try_parse_from(["fluxvm", "thaw"]).is_err());
    }

    #[test]
    fn frozen_takes_only_the_vm_id() {
        let id = Uuid::nil();
        let Command::Frozen { id: parsed } = parse(&["frozen", &id.to_string()]) else {
            panic!("expected Command::Frozen");
        };
        assert_eq!(parsed, id);
    }

    #[test]
    fn frozen_requires_an_id() {
        assert!(Cli::try_parse_from(["fluxvm", "frozen"]).is_err());
    }

    /// `freeze`/`thaw`/`frozen` are three distinct commands, not aliases of
    /// each other or of `pause`/`resume` — a copy-paste bug wiring `thaw`'s
    /// arm to call `m.freeze()` (both take just an id, so the type checker
    /// wouldn't catch it) would otherwise only surface at runtime.
    #[test]
    fn freeze_thaw_frozen_are_distinct_from_each_other_and_from_pause_resume() {
        let id = Uuid::nil().to_string();
        assert!(matches!(parse(&["freeze", &id]), Command::Freeze { .. }));
        assert!(matches!(parse(&["thaw", &id]), Command::Thaw { .. }));
        assert!(matches!(parse(&["frozen", &id]), Command::Frozen { .. }));
        assert!(matches!(parse(&["pause", &id]), Command::Pause { .. }));
        assert!(matches!(parse(&["resume", &id]), Command::Resume { .. }));
    }
}

#[cfg(test)]
mod resources_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn parses_a_single_flag() {
        let id = Uuid::nil();
        let Command::Resources {
            id: parsed_id,
            cpu_quota_percent,
            memory_max_bytes,
            io_weight,
            pids_max,
            cpuset_cpus,
        } = parse(&["resources", &id.to_string(), "--cpu-quota-percent", "150"])
        else {
            panic!("expected Command::Resources");
        };
        assert_eq!(parsed_id, id);
        assert_eq!(cpu_quota_percent, Some(150));
        assert_eq!(memory_max_bytes, None);
        assert_eq!(io_weight, None);
        assert_eq!(pids_max, None);
        assert_eq!(cpuset_cpus, None);
    }

    #[test]
    fn parses_every_flag_together() {
        let id = Uuid::nil();
        let Command::Resources {
            id: parsed_id,
            cpu_quota_percent,
            memory_max_bytes,
            io_weight,
            pids_max,
            cpuset_cpus,
        } = parse(&[
            "resources",
            &id.to_string(),
            "--cpu-quota-percent",
            "150",
            "--memory-max-bytes",
            "536870912",
            "--io-weight",
            "250",
            "--pids-max",
            "64",
            "--cpuset-cpus",
            "0-1,4",
        ])
        else {
            panic!("expected Command::Resources");
        };
        assert_eq!(parsed_id, id);
        assert_eq!(cpu_quota_percent, Some(150));
        assert_eq!(memory_max_bytes, Some(536_870_912));
        assert_eq!(io_weight, Some(250));
        assert_eq!(pids_max, Some(64));
        assert_eq!(cpuset_cpus.as_deref(), Some("0-1,4"));
    }

    #[test]
    fn requires_an_id() {
        assert!(Cli::try_parse_from(["fluxvm", "resources"]).is_err());
    }

    #[test]
    fn all_flags_are_optional_at_the_clap_layer() {
        // clap itself allows zero flags -- the "at least one field" rule is
        // enforced at runtime in main()'s match arm, not by clap, since
        // ResourcePatch's own all-Option shape gives clap no way to express
        // "at least one of these".
        let id = Uuid::nil();
        assert!(matches!(
            parse(&["resources", &id.to_string()]),
            Command::Resources { .. }
        ));
    }

    #[test]
    fn is_distinct_from_freeze_and_pause() {
        let id = Uuid::nil().to_string();
        assert!(matches!(
            parse(&["resources", &id, "--pids-max", "8"]),
            Command::Resources { .. }
        ));
        assert!(matches!(parse(&["freeze", &id]), Command::Freeze { .. }));
        assert!(matches!(parse(&["pause", &id]), Command::Pause { .. }));
    }

    // --- parse_cpuset_spec ---

    #[test]
    fn cpuset_spec_parses_a_single_range() {
        assert_eq!(parse_cpuset_spec("0-3").unwrap(), vec![0, 1, 2, 3]);
    }

    #[test]
    fn cpuset_spec_parses_a_comma_list() {
        assert_eq!(parse_cpuset_spec("0,2,4").unwrap(), vec![0, 2, 4]);
    }

    #[test]
    fn cpuset_spec_parses_mixed_ranges_and_singletons() {
        assert_eq!(parse_cpuset_spec("0-1,4,6-7").unwrap(), vec![0, 1, 4, 6, 7]);
    }

    #[test]
    fn cpuset_spec_sorts_and_dedups() {
        assert_eq!(parse_cpuset_spec("4,0-1,1,0").unwrap(), vec![0, 1, 4]);
    }

    #[test]
    fn cpuset_spec_tolerates_surrounding_whitespace() {
        assert_eq!(parse_cpuset_spec(" 0-1, 4 ").unwrap(), vec![0, 1, 4]);
    }

    #[test]
    fn cpuset_spec_rejects_empty_string() {
        let err = parse_cpuset_spec("").unwrap_err();
        assert!(err.to_string().contains("empty"));
    }

    #[test]
    fn cpuset_spec_rejects_an_empty_entry_between_commas() {
        assert!(parse_cpuset_spec("0,,1").is_err());
    }

    #[test]
    fn cpuset_spec_rejects_non_numeric_input() {
        assert!(parse_cpuset_spec("abc").is_err());
    }

    #[test]
    fn cpuset_spec_rejects_a_reversed_range_instead_of_silently_returning_empty() {
        // Plain `start..=end` with start > end is a silently-empty Rust
        // range -- without this check a typo like "5-2" would apply an
        // empty cpuset instead of erroring.
        let err = parse_cpuset_spec("5-2").unwrap_err();
        assert!(err.to_string().contains("start > end"));
    }
}

#[cfg(test)]
mod migrate_cli_tests {
    use super::*;

    /// `migrate start/status/cancel` parse into the field values documented
    /// above -- the same clap-wiring-bug class `agent_cli_tests` and
    /// `catalog_cli_tests` guard against for their own subcommands.
    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn migrate_start_parses_destination_and_defaults_mode_to_pre_copy() {
        let id = Uuid::nil();
        let Command::Migrate {
            command:
                MigrateCommand::Start {
                    id: parsed_id,
                    destination,
                    mode,
                    bandwidth_mbps,
                    max_downtime_ms,
                    multifd_channels,
                },
        } = parse(&[
            "migrate",
            "start",
            &id.to_string(),
            "--destination",
            "tcp:10.0.0.9:49152",
        ])
        else {
            panic!("expected Command::Migrate/MigrateCommand::Start");
        };
        assert_eq!(parsed_id, id);
        assert_eq!(destination, "tcp:10.0.0.9:49152");
        assert_eq!(mode, "pre-copy", "mode must default to pre-copy");
        assert_eq!(bandwidth_mbps, None);
        assert_eq!(max_downtime_ms, None);
        assert_eq!(multifd_channels, None);
    }

    #[test]
    fn migrate_start_parses_all_optional_tuning_flags() {
        let id = Uuid::nil();
        let Command::Migrate {
            command:
                MigrateCommand::Start {
                    mode,
                    bandwidth_mbps,
                    max_downtime_ms,
                    multifd_channels,
                    ..
                },
        } = parse(&[
            "migrate",
            "start",
            &id.to_string(),
            "--destination",
            "unix:/run/fluxvm/migrate.sock",
            "--mode",
            "post-copy",
            "--bandwidth-mbps",
            "500",
            "--max-downtime-ms",
            "300",
            "--multifd-channels",
            "4",
        ])
        else {
            panic!("expected Command::Migrate/MigrateCommand::Start");
        };
        assert_eq!(mode, "post-copy");
        assert_eq!(bandwidth_mbps, Some(500));
        assert_eq!(max_downtime_ms, Some(300));
        assert_eq!(multifd_channels, Some(4));
    }

    #[test]
    fn migrate_start_requires_a_destination() {
        let id = Uuid::nil().to_string();
        assert!(Cli::try_parse_from(["fluxvm", "migrate", "start", &id]).is_err());
    }

    #[test]
    fn migrate_status_takes_only_the_vm_id() {
        let id = Uuid::nil();
        let Command::Migrate {
            command: MigrateCommand::Status { id: parsed },
        } = parse(&["migrate", "status", &id.to_string()])
        else {
            panic!("expected Command::Migrate/MigrateCommand::Status");
        };
        assert_eq!(parsed, id);
    }

    #[test]
    fn migrate_cancel_takes_only_the_vm_id() {
        let id = Uuid::nil();
        let Command::Migrate {
            command: MigrateCommand::Cancel { id: parsed },
        } = parse(&["migrate", "cancel", &id.to_string()])
        else {
            panic!("expected Command::Migrate/MigrateCommand::Cancel");
        };
        assert_eq!(parsed, id);
    }

    /// `parse_migration_mode` matches `MigrationMode`'s own kebab-case wire
    /// spelling exactly and rejects anything else with a clear error,
    /// rather than silently falling back to a default the caller didn't ask
    /// for.
    #[test]
    fn parse_migration_mode_accepts_the_two_wire_values() {
        assert_eq!(
            parse_migration_mode("pre-copy").unwrap(),
            MigrationMode::PreCopy
        );
        assert_eq!(
            parse_migration_mode("post-copy").unwrap(),
            MigrationMode::PostCopy
        );
    }

    #[test]
    fn parse_migration_mode_rejects_unknown_values() {
        let err = parse_migration_mode("precopy").unwrap_err();
        assert!(
            err.to_string().contains("unknown migration mode"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn migrate_receiver_create_parses_required_flags() {
        let Command::Migrate {
            command:
                MigrateCommand::Receiver {
                    command:
                        MigrateReceiverCommand::Create {
                            disk,
                            disk_format,
                            vcpus,
                            memory_mib,
                            listen_port,
                            ..
                        },
                },
        } = parse(&[
            "migrate",
            "receiver",
            "create",
            "--disk",
            "/var/lib/fluxvm/shared.raw",
            "--vcpus",
            "2",
            "--memory-mib",
            "2048",
            "--listen-port",
            "4444",
        ])
        else {
            panic!("expected MigrateReceiverCommand::Create");
        };
        assert_eq!(disk, PathBuf::from("/var/lib/fluxvm/shared.raw"));
        assert_eq!(disk_format, "raw");
        assert_eq!(vcpus, 2);
        assert_eq!(memory_mib, 2048);
        assert_eq!(listen_port, 4444);
    }

    #[test]
    fn migrate_receiver_activate_and_delete_parse() {
        let id = Uuid::nil();
        let Command::Migrate {
            command:
                MigrateCommand::Receiver {
                    command: MigrateReceiverCommand::Activate { id: parsed, token },
                },
        } = parse(&[
            "migrate",
            "receiver",
            "activate",
            &id.to_string(),
            "--token",
            "secret",
        ])
        else {
            panic!("expected MigrateReceiverCommand::Activate");
        };
        assert_eq!(parsed, id);
        assert_eq!(token, "secret");

        let Command::Migrate {
            command:
                MigrateCommand::Receiver {
                    command: MigrateReceiverCommand::Delete { id: parsed },
                },
        } = parse(&["migrate", "receiver", "delete", &id.to_string()])
        else {
            panic!("expected MigrateReceiverCommand::Delete");
        };
        assert_eq!(parsed, id);
    }
}

#[cfg(test)]
mod stats_pressure_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn stats_and_pressure_take_only_the_vm_id() {
        let id = Uuid::nil();
        let Command::Stats { id: parsed } = parse(&["stats", &id.to_string()]) else {
            panic!("expected Command::Stats");
        };
        assert_eq!(parsed, id);
        let Command::Pressure { id: parsed } = parse(&["pressure", &id.to_string()]) else {
            panic!("expected Command::Pressure");
        };
        assert_eq!(parsed, id);
    }

    #[test]
    fn stats_and_pressure_require_an_id() {
        assert!(Cli::try_parse_from(["fluxvm", "stats"]).is_err());
        assert!(Cli::try_parse_from(["fluxvm", "pressure"]).is_err());
    }
}

#[cfg(test)]
mod hotplug_snapshot_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn hotplug_cpu_memory_share_parse() {
        let id = Uuid::nil();
        let Command::Hotplug {
            command:
                HotplugCommand::Cpu {
                    id: parsed,
                    add_vcpus,
                },
        } = parse(&["hotplug", "cpu", &id.to_string(), "--add-vcpus", "2"])
        else {
            panic!("expected HotplugCommand::Cpu");
        };
        assert_eq!(parsed, id);
        assert_eq!(add_vcpus, 2);

        let Command::Hotplug {
            command:
                HotplugCommand::Memory {
                    id: parsed,
                    add_memory_mib,
                },
        } = parse(&[
            "hotplug",
            "memory",
            &id.to_string(),
            "--add-memory-mib",
            "512",
        ])
        else {
            panic!("expected HotplugCommand::Memory");
        };
        assert_eq!(parsed, id);
        assert_eq!(add_memory_mib, 512);

        let Command::Hotplug {
            command:
                HotplugCommand::Share {
                    id: parsed,
                    host_path,
                    read_only,
                },
        } = parse(&[
            "hotplug",
            "share",
            &id.to_string(),
            "--host-path",
            "/mnt/data",
            "--read-only",
        ])
        else {
            panic!("expected HotplugCommand::Share");
        };
        assert_eq!(parsed, id);
        assert_eq!(host_path, PathBuf::from("/mnt/data"));
        assert!(read_only);
    }

    #[test]
    fn hotplug_nic_unplug_parse() {
        let id = Uuid::nil().to_string();
        let Command::Hotplug {
            command: HotplugCommand::NicUnplug { mac, tap, .. },
        } = parse(&["hotplug", "nic-unplug", &id, "--mac", "02:00:00:00:00:01"])
        else {
            panic!("expected HotplugCommand::NicUnplug");
        };
        assert_eq!(mac.as_deref(), Some("02:00:00:00:00:01"));
        assert!(tap.is_none());
        let fails = |a: &[&str]| Cli::try_parse_from([&["fluxvm"], a].concat()).is_err();
        assert!(fails(&["hotplug", "nic-unplug", &id]));
        assert!(fails(&[
            "hotplug",
            "nic-unplug",
            &id,
            "--mac",
            "m",
            "--tap",
            "t"
        ]));
    }

    #[test]
    fn hotplug_nic_bridge_and_direct_parse() {
        let id = Uuid::nil();
        let Command::Hotplug {
            command: HotplugCommand::Nic {
                bridge, outer, mac, ..
            },
        } = parse(&[
            "hotplug",
            "nic",
            &id.to_string(),
            "--bridge",
            "br0",
            "--mac",
            "52:54:00:12:34:56",
        ])
        else {
            panic!("expected HotplugCommand::Nic");
        };
        assert_eq!(bridge.as_deref(), Some("br0"));
        assert!(outer.is_none());
        assert_eq!(mac.as_deref(), Some("52:54:00:12:34:56"));

        let Command::Hotplug {
            command:
                HotplugCommand::Nic {
                    outer,
                    mode,
                    guest_ip,
                    ..
                },
        } = parse(&[
            "hotplug",
            "nic",
            &id.to_string(),
            "--outer",
            "eth0",
            "--mode",
            "l2-uplink",
            "--guest-ip",
            "10.0.0.5",
        ])
        else {
            panic!("expected HotplugCommand::Nic direct");
        };
        assert_eq!(outer.as_deref(), Some("eth0"));
        assert_eq!(mode, "l2-uplink");
        assert_eq!(guest_ip, vec!["10.0.0.5".to_string()]);
    }

    #[test]
    fn snapshot_and_start_from_snapshot_parse() {
        let id = Uuid::nil();
        let Command::Snapshot { id: parsed, tag } =
            parse(&["snapshot", &id.to_string(), "--tag", "boot"])
        else {
            panic!("expected Command::Snapshot");
        };
        assert_eq!(parsed, id);
        assert_eq!(tag, "boot");

        let Command::StartFromSnapshot { id: parsed, tag } =
            parse(&["start-from-snapshot", &id.to_string(), "--tag", "boot"])
        else {
            panic!("expected Command::StartFromSnapshot");
        };
        assert_eq!(parsed, id);
        assert_eq!(tag, "boot");
    }
}

#[cfg(test)]
mod sandbox_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn sandbox_run_runtime_flags_and_inspect_parse() {
        let Command::Sandbox {
            command: SandboxCommand::Run(args),
        } = parse(&[
            "sandbox",
            "run",
            "alpine:3.22",
            "--runtime",
            "container",
            "--trust",
            "dev",
            "--allow-container-untrusted",
            "--cpu-percent",
            "50",
            "--pids",
            "64",
            "--net",
            "host",
            "--print-unit",
        ])
        else {
            panic!("expected SandboxCommand::Run");
        };
        assert_eq!(args.rt.runtime.as_deref(), Some("container"));
        assert_eq!(args.rt.trust.as_deref(), Some("dev"));
        assert!(args.rt.allow_container_untrusted && args.rt.print_unit);
        assert_eq!((args.rt.cpu_percent, args.rt.pids), (Some(50), Some(64)));
        let id = Uuid::new_v4();
        let Command::Sandbox {
            command: SandboxCommand::Inspect { id: got, unit },
        } = parse(&["sandbox", "inspect", &id.to_string(), "--unit"])
        else {
            panic!("expected SandboxCommand::Inspect");
        };
        assert_eq!(got, id);
        assert!(unit);
        assert!(matches!(
            parse(&["sandbox", "runtimes"]),
            Command::Sandbox {
                command: SandboxCommand::Runtimes
            }
        ));
    }

    #[test]
    fn sandbox_run_and_logs_parse() {
        let Command::Sandbox {
            command: SandboxCommand::Run(args),
        } = parse(&[
            "sandbox",
            "run",
            "alpine:3.22",
            "--rm",
            "--offline",
            "-e",
            "A=1",
            "--",
            "sh",
            "-c",
            "exit 3",
        ])
        else {
            panic!("expected SandboxCommand::Run");
        };
        assert_eq!(args.image, "alpine:3.22");
        assert!(args.rm && args.offline);
        assert_eq!(args.env, ["A=1"]);
        assert_eq!(args.command, ["sh", "-c", "exit 3"]);

        let id = Uuid::nil();
        let Command::Sandbox {
            command: SandboxCommand::Logs { id: parsed, lines },
        } = parse(&["sandbox", "logs", &id.to_string(), "--lines", "5"])
        else {
            panic!("expected SandboxCommand::Logs");
        };
        assert_eq!((parsed, lines), (id, 5));
    }

    #[test]
    fn sandbox_create_list_snapshot_parse() {
        let Command::Sandbox {
            command: SandboxCommand::Create { spec },
        } = parse(&["sandbox", "create", "--spec", "/tmp/sandbox.json"])
        else {
            panic!("expected SandboxCommand::Create");
        };
        assert_eq!(spec, PathBuf::from("/tmp/sandbox.json"));

        assert!(matches!(
            parse(&["sandbox", "list"]),
            Command::Sandbox {
                command: SandboxCommand::List
            }
        ));

        let id = Uuid::nil();
        let Command::Sandbox {
            command: SandboxCommand::Snapshot { id: parsed, path },
        } = parse(&[
            "sandbox",
            "snapshot",
            &id.to_string(),
            "--path",
            "/tmp/snap.qcow2",
        ])
        else {
            panic!("expected SandboxCommand::Snapshot");
        };
        assert_eq!(parsed, id);
        assert_eq!(path, PathBuf::from("/tmp/snap.qcow2"));
    }

    #[test]
    fn sandbox_fs_and_process_parse() {
        let id = Uuid::nil();
        let Command::Sandbox {
            command: SandboxCommand::FsRead { id: parsed, path },
        } = parse(&[
            "sandbox",
            "fs-read",
            &id.to_string(),
            "--path",
            "/etc/os-release",
        ])
        else {
            panic!("expected SandboxCommand::FsRead");
        };
        assert_eq!(parsed, id);
        assert_eq!(path, "/etc/os-release");

        let Command::Sandbox {
            command:
                SandboxCommand::FsWrite {
                    id: parsed,
                    path,
                    local,
                    mode,
                },
        } = parse(&[
            "sandbox",
            "fs-write",
            &id.to_string(),
            "--path",
            "/tmp/out",
            "--local",
            "/tmp/in",
            "--mode",
            "600",
        ])
        else {
            panic!("expected SandboxCommand::FsWrite");
        };
        assert_eq!(parsed, id);
        assert_eq!(path, "/tmp/out");
        assert_eq!(local, PathBuf::from("/tmp/in"));
        assert_eq!(mode, Some(0o600));

        let Command::Sandbox {
            command:
                SandboxCommand::Process {
                    id: parsed,
                    timeout_seconds,
                    command,
                },
        } = parse(&[
            "sandbox",
            "process",
            &id.to_string(),
            "--timeout-seconds",
            "30",
            "echo",
            "hi",
        ])
        else {
            panic!("expected SandboxCommand::Process");
        };
        assert_eq!(parsed, id);
        assert_eq!(timeout_seconds, Some(30));
        assert_eq!(command, vec!["echo".to_string(), "hi".to_string()]);
    }
}

#[cfg(test)]
mod cpuset_network_logs_health_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn cpuset_logs_and_probes_parse() {
        let id = Uuid::nil();
        let Command::Cpuset { id: parsed } = parse(&["cpuset", &id.to_string()]) else {
            panic!("expected Command::Cpuset");
        };
        assert_eq!(parsed, id);

        let Command::Logs {
            id: parsed,
            lines,
            follow,
        } = parse(&["logs", &id.to_string(), "--lines", "50", "--follow"])
        else {
            panic!("expected Command::Logs");
        };
        assert_eq!(parsed, id);
        assert_eq!(lines, 50);
        assert!(follow);

        assert!(matches!(parse(&["healthz"]), Command::Healthz));
        assert!(matches!(parse(&["readyz"]), Command::Readyz));
        let Command::Metrics { token } = parse(&["metrics", "--token", "t"]) else {
            panic!("expected Command::Metrics");
        };
        assert_eq!(token.as_deref(), Some("t"));
    }

    #[test]
    fn network_subcommands_parse() {
        let id = Uuid::nil();
        assert!(matches!(
            parse(&["network", "policy", &id.to_string()]),
            Command::Network {
                command: NetworkCommand::Policy { .. }
            }
        ));
        assert!(matches!(
            parse(&["network", "effective", &id.to_string()]),
            Command::Network {
                command: NetworkCommand::Effective { .. }
            }
        ));
        assert!(matches!(
            parse(&["network", "status", &id.to_string()]),
            Command::Network {
                command: NetworkCommand::Status { .. }
            }
        ));
        assert!(matches!(
            parse(&["network", "stats", &id.to_string()]),
            Command::Network {
                command: NetworkCommand::Stats { .. }
            }
        ));
        let Command::Network {
            command: NetworkCommand::Flows { id: parsed, limit },
        } = parse(&["network", "flows", &id.to_string(), "--limit", "20"])
        else {
            panic!("expected NetworkCommand::Flows");
        };
        assert_eq!(parsed, id);
        assert_eq!(limit, 20);

        let Command::Network {
            command: NetworkCommand::SetPolicy { id: parsed, spec },
        } = parse(&[
            "network",
            "set-policy",
            &id.to_string(),
            "--spec",
            "/tmp/pol.json",
        ])
        else {
            panic!("expected NetworkCommand::SetPolicy");
        };
        assert_eq!(parsed, id);
        assert_eq!(spec, PathBuf::from("/tmp/pol.json"));
    }
}

#[cfg(test)]
mod machinectl_parity_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn login_and_shell_alias_console() {
        let id = Uuid::nil();
        assert!(matches!(
            parse(&["login", &id.to_string()]),
            Command::Console { command, .. } if command.is_empty()
        ));
        assert!(matches!(
            parse(&["shell", &id.to_string()]),
            Command::Console { command, .. } if command.is_empty()
        ));
        let Command::Console { command, .. } = parse(&["shell", &id.to_string(), "uname", "-a"])
        else {
            panic!("expected Console with command");
        };
        assert_eq!(command, vec!["uname".to_string(), "-a".to_string()]);
    }

    #[test]
    fn port_forward_parses() {
        let args = |a: &[&str]| match parse(a) {
            Command::PortForward(p) => p,
            _ => panic!("expected Command::PortForward"),
        };
        let a = args(&["port-forward", "web", "8080:80", "5432", "-l", "dev"]);
        assert_eq!(a.vm.as_deref(), Some("web"));
        assert_eq!(a.ports, ["8080:80", "5432"]);
        assert_eq!(a.user.as_deref(), Some("dev"));
        assert!(!a.list && !a.stop);
        assert!(args(&["port-forward", "--list"]).vm.is_none());
        let a = args(&["port-forward", "--stop", "web", "8080"]);
        assert!(a.stop);
        assert_eq!(a.ports, ["8080"]);
        for bad in [
            &["port-forward"][..],
            &["port-forward", "--stop"],
            &["port-forward", "--list", "--stop", "web"],
            &["port-forward", "--list", "web", "80"],
        ] {
            let argv = std::iter::once("fluxctl").chain(bad.iter().copied());
            assert!(Cli::try_parse_from(argv).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn ssh_poweroff_reboot_kill_show_bind_parse() {
        let id = Uuid::nil();
        let Command::Ssh {
            id: parsed,
            user,
            port,
            cwd,
            ssh_args,
        } = parse(&[
            "ssh",
            &id.to_string(),
            "-l",
            "ubuntu",
            "-p",
            "2222",
            "uptime",
        ])
        else {
            panic!("expected Command::Ssh");
        };
        assert_eq!(parsed, id);
        assert_eq!(user.as_deref(), Some("ubuntu"));
        assert_eq!(port, 2222);
        assert_eq!(ssh_args, vec!["uptime".to_string()]);
        assert!(!cwd);

        // `--cwd` is ours before the command, and the command's afterwards.
        let Command::Ssh { cwd, ssh_args, .. } =
            parse(&["ssh", &id.to_string(), "--cwd", "ls", "-la"])
        else {
            panic!("expected Command::Ssh");
        };
        assert!(cwd);
        assert_eq!(ssh_args, ["ls", "-la"]);
        let Command::Ssh { cwd, ssh_args, .. } = parse(&["ssh", &id.to_string(), "ls", "--cwd"])
        else {
            panic!("expected Command::Ssh");
        };
        assert!(!cwd);
        assert_eq!(ssh_args, ["ls", "--cwd"]);

        // No -l: the user is decided later, from the VM's own cloud-init.
        assert!(matches!(
            parse(&["ssh", &id.to_string()]),
            Command::Ssh {
                user: None,
                port: 22,
                ..
            }
        ));
        assert!(matches!(
            parse(&["show", &id.to_string()]),
            Command::Show { .. }
        ));
        assert!(matches!(
            parse(&["poweroff", &id.to_string()]),
            Command::Poweroff { .. }
        ));
        assert!(matches!(
            parse(&["reboot", &id.to_string()]),
            Command::Reboot { .. }
        ));
        assert!(matches!(
            parse(&["kill", &id.to_string()]),
            Command::Kill { .. }
        ));
        let Command::Bind {
            host_path,
            read_only,
            ..
        } = parse(&["bind", &id.to_string(), "/var/data", "--read-only"])
        else {
            panic!("expected Command::Bind");
        };
        assert_eq!(host_path, PathBuf::from("/var/data"));
        assert!(read_only);
    }

    #[test]
    fn terminate_aliases_delete() {
        let id = Uuid::nil();
        assert!(matches!(
            parse(&["terminate", &id.to_string()]),
            Command::Terminate { .. }
        ));
    }

    #[test]
    fn enable_disable_and_image_verbs_parse() {
        let id = Uuid::nil();
        assert!(matches!(
            parse(&["enable", &id.to_string()]),
            Command::Enable { .. }
        ));
        assert!(matches!(
            parse(&["disable", &id.to_string()]),
            Command::Disable { .. }
        ));
        assert!(matches!(parse(&["list-images"]), Command::ListImages));
        let Command::Image {
            command:
                ImageCommand::Push {
                    file,
                    reference,
                    format,
                    ..
                },
        } = parse(&[
            "image",
            "push",
            "d.qcow2",
            "localhost:5000/a/b:1",
            "--format",
            "qcow2",
        ])
        else {
            panic!("image push");
        };
        assert_eq!(file, PathBuf::from("d.qcow2"));
        assert_eq!(reference, "localhost:5000/a/b:1");
        assert_eq!(format.as_deref(), Some("qcow2"));
        assert!(matches!(
            parse(&["image", "pull-disk", "localhost:5000/a/b:1", "out.raw"]),
            Command::Image {
                command: ImageCommand::PullDisk { .. }
            }
        ));
        assert!(matches!(
            parse(&["image-status", "ubuntu"]),
            Command::ImageStatus { .. }
        ));
        assert!(matches!(
            parse(&["show-image", "ubuntu"]),
            Command::ImageStatus { .. }
        ));
        assert!(matches!(parse(&["clone", "a", "b"]), Command::Clone { .. }));
        assert!(matches!(
            parse(&["pull-raw", "img", "--source", "https://example/x.qcow2"]),
            Command::PullRaw { .. }
        ));
        assert!(matches!(
            parse(&["set-limit", &id.to_string(), "--pids-max", "64"]),
            Command::Resources { .. }
        ));
        assert!(matches!(parse(&["list-transfers"]), Command::ListTransfers));
        assert!(matches!(parse(&["clean"]), Command::Clean));
    }

    #[test]
    fn status_with_id_is_vm_status() {
        let id = Uuid::nil();
        let Command::Status {
            id: Some(parsed),
            verbose: false,
        } = parse(&["status", &id.to_string()])
        else {
            panic!("expected Status with id");
        };
        assert_eq!(parsed, id);
    }
}

#[cfg(test)]
mod backlog_tier1_cli_tests {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        let mut full = vec!["fluxctl"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap()
    }

    #[test]
    fn restart_rename_label_parse() {
        let id = Uuid::nil();
        assert!(matches!(
            cli(&["restart", &id.to_string()]).command,
            Command::Restart { target: Target { id: Some(p), selector: None, .. } } if p == id
        ));
        let Command::RenameVm { new_name, .. } =
            cli(&["rename-vm", &id.to_string(), "web-2"]).command
        else {
            panic!("expected RenameVm");
        };
        assert_eq!(new_name, "web-2");
        let Command::Label { labels, .. } =
            cli(&["label", &id.to_string(), "env=prod", "team-"]).command
        else {
            panic!("expected Label");
        };
        assert_eq!(
            labels,
            vec![
                ("env".to_string(), Some("prod".to_string())),
                ("team".to_string(), None)
            ]
        );
        assert!(Cli::try_parse_from(["fluxctl", "label", &id.to_string(), "bad"]).is_err());
    }

    #[test]
    fn the_hints_kube_run_prints_are_commands_that_parse() {
        // `kube run` prints `kube apps --cluster NAME` and `kube forward APP --cluster NAME`; they must be accepted.
        for args in [
            ["fluxctl", "kube", "apps", "--cluster", "q1"].as_slice(),
            ["fluxctl", "kube", "forward", "web", "--cluster", "q1"].as_slice(),
        ] {
            assert!(Cli::try_parse_from(args).is_ok(), "{args:?}");
        }
    }

    #[test]
    fn every_subcommand_has_consistent_arguments() {
        Cli::command().debug_assert();
        assert!(matches!(
            cli(&["import-compose", "c.yml", "--out", "f.toml"]).command,
            Command::ImportCompose {
                output: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn the_cheatsheet_commands_all_parse_with_the_real_cli() {
        for (_, rows) in fluxvm_core::cheatsheet::SHEET {
            for (c, _) in *rows {
                let argv: Vec<&str> = c.split_whitespace().collect();
                Cli::try_parse_from(&argv).unwrap_or_else(|e| panic!("{c}: {e}"));
            }
        }
    }

    #[test]
    fn completion_config_upgrade_and_templates_parse() {
        for argv in [
            &["completion", "zsh"][..],
            &["completion", "install", "--shell", "fish", "--dry-run"],
            &["config", "set", "cli.upgrade_url", "https://m/r"],
            &["config", "get", "listen"],
            &["config", "ls", "--json"],
            &["config", "path"],
            &["upgrade", "--check", "--url", "file:///tmp/r"],
            &["templates", "run", "redis", "--yes", "--json"],
            &["templates", "down", "whoami", "--cluster", "lab"],
        ] {
            let mut v = vec!["fluxctl"];
            v.extend(argv);
            Cli::try_parse_from(&v).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
        }
    }

    #[test]
    fn snapshot_list_delete_wait_events_quota_completions_parse() {
        let id = Uuid::nil();
        assert!(matches!(
            cli(&["snapshot-list", &id.to_string()]).command,
            Command::SnapshotList { .. }
        ));
        assert!(matches!(
            cli(&["snapshot-delete", &id.to_string(), "--tag", "t1"]).command,
            Command::SnapshotDelete { tag, .. } if tag == "t1"
        ));
        assert!(matches!(
            cli(&["wait", &id.to_string(), "--for", "agent", "--timeout", "5"]).command,
            Command::Wait { for_state, timeout: 5, .. } if for_state == "agent"
        ));
        assert!(
            Cli::try_parse_from(["fluxctl", "wait", &id.to_string(), "--for", "bogus"]).is_err()
        );
        assert!(matches!(
            cli(&["events", "--follow", "--event", "vm."]).command,
            Command::Events(ref e) if e.follow
        ));
        assert!(matches!(
            cli(&["alerts", "snooze", "vm.oom:web", "--hours", "2"]).command,
            Command::Alerts(ref a) if a.command.is_some()
        ));
        assert!(matches!(
            cli(&["alerts", "--since", "7d", "--json"]).command,
            Command::Alerts(ref a) if a.json && a.since == "7d"
        ));
        assert!(matches!(cli(&["quota"]).command, Command::Quota { .. }));
        assert!(matches!(
            cli(&["completions", "zsh"]).command,
            Command::Completions { .. }
        ));
        assert!(matches!(
            cli(&["kernel", "fetch", "--dry-run", "--arch", "aarch64"]).command,
            Command::Kernel { .. }
        ));
        assert!(matches!(
            cli(&[
                "what-if",
                "p.json",
                "--probe",
                "tcp://10.0.0.1:443",
                "--auto"
            ])
            .command,
            Command::WhatIf(_)
        ));
        assert!(matches!(
            cli(&["config", "check", "fluxvm.toml", "--strict", "--offline"]).command,
            Command::Config { .. }
        ));
        assert!(matches!(
            cli(&["exec-policy", "check", "p.json", "--abi", "4"]).command,
            Command::ExecPolicy { .. }
        ));
        assert!(matches!(
            cli(&["explain", "NOT_FOUND"]).command,
            Command::Explain(_)
        ));
        for args in [
            &["docker", "context", "install"][..],
            &["docker", "context", "install", "--use", "--socket", "/s"],
            &["docker", "context", "uninstall"],
            &["docker", "context", "status", "--json"],
        ] {
            assert!(matches!(
                cli(args).command,
                Command::Docker {
                    command: DockerCommand::Context { .. }
                }
            ));
        }
        assert!(matches!(
            cli(&["vm-spec", "check", "vm.json", "--offline", "--strict"]).command,
            Command::VmSpec { .. }
        ));
        assert!(matches!(
            cli(&[
                "host-compat",
                "check",
                "a.json",
                "b.json",
                "--spec",
                "vm.json",
                "--strict"
            ])
            .command,
            Command::HostCompat { .. }
        ));
        assert!(matches!(
            cli(&["place", "advise", "--host", "h.json", "--spec", "vm.json"]).command,
            Command::Place { .. }
        ));
        assert!(matches!(
            cli(&[
                "bench-report",
                "compare",
                "a.json",
                "b.json",
                "--threshold-pct",
                "5"
            ])
            .command,
            Command::BenchReport { .. }
        ));
        assert!(matches!(
            cli(&["cluster", "status", "--json", "-f", "fleet.yaml"]).command,
            Command::Cluster { .. }
        ));
        let Command::SupportBundle(b) =
            cli(&["support-bundle", "--out", "/tmp/b.tgz", "--log-lines", "50"]).command
        else {
            panic!("expected support-bundle");
        };
        assert_eq!(b.log_lines, Some(50));
        assert!(matches!(
            cli(&["support-bundle"]).command,
            Command::SupportBundle(_)
        ));
        let Command::Fix(f) = cli(&["fix", "--dry-run", "--sudo", "--yes"]).command else {
            panic!("expected fix");
        };
        assert!(f.dry_run && f.sudo && f.yes);
    }

    #[test]
    fn output_format_is_global_and_does_not_clash_with_subcommand_output() {
        assert_eq!(cli(&["list"]).output, output::OutputFormat::Json);
        assert_eq!(
            cli(&["-o", "table", "list"]).output,
            output::OutputFormat::Table
        );
        assert_eq!(
            cli(&["list", "-o", "wide"]).output,
            output::OutputFormat::Wide
        );
        let parsed = cli(&[
            "-o",
            "table",
            "trace",
            &Uuid::nil().to_string(),
            "--output",
            "jsonl",
        ]);
        assert_eq!(parsed.output, output::OutputFormat::Table);
        assert!(matches!(parsed.command, Command::Trace { output, .. } if output == "jsonl"));
    }

    #[test]
    fn label_edit_parser() {
        assert_eq!(
            parse_label_edit("a=b=c").unwrap(),
            ("a".into(), Some("b=c".into()))
        );
        assert_eq!(parse_label_edit("gone-").unwrap(), ("gone".into(), None));
        assert!(parse_label_edit("=x").is_err());
        assert!(parse_label_edit("-").is_err());
    }
}

#[cfg(test)]
mod tier2_cli_tests {
    use super::*;

    fn cli(args: &[&str]) -> Result<Cli, clap::Error> {
        let mut full = vec!["fluxctl"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full)
    }

    #[test]
    fn bulk_selector_or_id_but_not_both() {
        let id = Uuid::nil().to_string();
        assert!(matches!(
            cli(&["stop", "-l", "env=dev"]).unwrap().command,
            Command::Stop { target: Target { id: None, selector: Some(s), .. } } if s == "env=dev"
        ));
        assert!(matches!(
            cli(&["delete", "-l", "env=dev", "--yes"]).unwrap().command,
            Command::Delete {
                target: Target { yes: true, .. }
            }
        ));
        assert!(cli(&["start", &id]).is_ok());
        assert!(cli(&["start"]).is_err());
        assert!(cli(&["restart", &id, "-l", "env=dev"]).is_err());
        assert!(matches!(
            cli(&["list", "-l", "team"]).unwrap().command,
            Command::List {
                selector: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn clone_disk_serial_backup_parse() {
        let id = Uuid::nil().to_string();
        assert!(matches!(
            cli(&["clone-vm", &id, "web-2"]).unwrap().command,
            Command::CloneVm { new_name, .. } if new_name == "web-2"
        ));
        assert!(matches!(
            cli(&["disk", "attach", &id, "data", "--size-gib", "10"])
                .unwrap()
                .command,
            Command::Disk {
                command: DiskCommand::Attach {
                    size_gib: Some(10),
                    ..
                }
            }
        ));
        assert!(matches!(
            cli(&["disk", "attach", &id, "pvc", "--path", "/dev/rbd0"])
                .unwrap()
                .command,
            Command::Disk {
                command: DiskCommand::Attach {
                    size_gib: None,
                    path: Some(_),
                    ..
                }
            }
        ));
        assert!(
            cli(&[
                "disk",
                "attach",
                &id,
                "x",
                "--size-gib",
                "1",
                "--path",
                "/a"
            ])
            .is_err()
        );
        let src = "22222222-2222-2222-2222-222222222222";
        assert!(matches!(
            cli(&[
                "disk",
                "attach",
                &id,
                "snap",
                "--from-vm",
                src,
                "--from-disk",
                "data"
            ])
            .unwrap()
            .command,
            Command::Disk {
                command: DiskCommand::Attach {
                    size_gib: None,
                    from_vm: Some(_),
                    from_disk: Some(_),
                    ..
                }
            }
        ));
        assert!(
            cli(&[
                "disk",
                "attach",
                &id,
                "snap",
                "--from-vm",
                src,
                "--size-gib",
                "1"
            ])
            .is_err()
        );
        assert!(cli(&["disk", "attach", &id, "snap", "--from-disk", "data"]).is_err());
        assert!(matches!(
            cli(&["disk", "resize", &id, "root", "--size-gib", "20"])
                .unwrap()
                .command,
            Command::Disk {
                command: DiskCommand::Resize { size_gib: 20, .. }
            }
        ));
        assert!(cli(&["disk", "attach", &id, "data"]).is_err());
        assert!(matches!(
            cli(&["macos-pool", "checkout"]).unwrap().command,
            Command::MacosPool {
                command: MacosPoolCommand::Checkout
            }
        ));
        assert!(matches!(
            cli(&["macos-pool", "return", &id]).unwrap().command,
            Command::MacosPool {
                command: MacosPoolCommand::Return { .. }
            }
        ));
        assert!(cli(&["macos-pool", "enroll"]).is_err());
        assert!(matches!(
            cli(&["disk", "list", &id]).unwrap().command,
            Command::Disk {
                command: DiskCommand::List { .. }
            }
        ));
        assert!(matches!(
            cli(&["serial", &id]).unwrap().command,
            Command::Serial { .. }
        ));
        assert!(matches!(
            cli(&["screenshot", &id, "--out", "s.png", "--max-width", "1280"])
                .unwrap()
                .command,
            Command::Screenshot {
                max_width: Some(1280),
                ..
            }
        ));
        assert!(matches!(
            cli(&["input", &id, r#"{"action":"key","key":"enter"}"#, "--text", "ls"]).unwrap().command,
            Command::Input { actions, text: Some(_), .. } if actions.len() == 1
        ));
        assert!(matches!(
            cli(&["port-connect", &id, "agent"]).unwrap().command,
            Command::PortConnect { name, .. } if name == "agent"
        ));
        assert!(matches!(
            cli(&["backup", &id, "--compress"]).unwrap().command,
            Command::Backup {
                compress: true,
                dest: None,
                quiesce: fluxvm_core::model::BackupQuiesce::Auto,
                ..
            }
        ));
        assert!(matches!(
            cli(&["backup", &id, "--quiesce", "required"])
                .unwrap()
                .command,
            Command::Backup {
                quiesce: fluxvm_core::model::BackupQuiesce::Required,
                ..
            }
        ));
        assert!(cli(&["backup", &id, "--quiesce", "maybe"]).is_err());
        assert!(matches!(
            cli(&["backup", &id, "--name", "db-1"]).unwrap().command,
            Command::Backup { name: Some(n), .. } if n == "db-1"
        ));
        assert!(cli(&["backup", &id, "--name", "a", "--dest", "/tmp/a"]).is_err());
        assert!(matches!(
            cli(&["restore-backup", &id, "db-1"]).unwrap().command,
            Command::RestoreBackup { name, .. } if name == "db-1"
        ));
    }

    #[test]
    fn the_vm_group_is_the_same_command_as_the_hyphenated_verb() {
        let id = Uuid::new_v4().to_string();
        let lifted = |args: &[&str]| lift_vm_group(Cli::try_parse_from(args).unwrap().command);
        assert!(matches!(
            lifted(&["fluxctl", "vm", "clone", &id, "web-2"]),
            Command::CloneVm { new_name, .. } if new_name == "web-2"
        ));
        assert!(matches!(
            lifted(&["fluxctl", "vm", "rename", &id, "db"]),
            Command::RenameVm { new_name, .. } if new_name == "db"
        ));
        match lifted(&[
            "fluxctl", "vm", "fork", &id, "-n", "3", "--prefix", "w", "--hook", "true",
        ]) {
            Command::ForkVm(a) => assert_eq!(
                (a.count, a.prefix.as_deref(), a.hooks.len()),
                (3, Some("w"), 1)
            ),
            _ => panic!("expected ForkVm"),
        }
        // The old spellings still parse and are recognised for the hint; `vm <verb>` as typed is not one.
        for (old, new) in [
            ("rename-vm", "vm rename"),
            ("clone-vm", "vm clone"),
            ("fork-vm", "vm fork"),
        ] {
            let mut args = vec!["fluxctl", old, &id];
            if old != "fork-vm" {
                args.push("x");
            }
            let c = Cli::try_parse_from(args).unwrap().command;
            assert_eq!(renamed_verb(&c), Some((old, new)));
        }
        let typed = Cli::try_parse_from(["fluxctl", "vm", "clone", &id, "x"]).unwrap();
        assert!(renamed_verb(&typed.command).is_none());
        assert!(Cli::try_parse_from(["fluxctl", "vm", "reboot", &id]).is_err());
    }

    #[test]
    fn server_flag_is_global() {
        let c = cli(&["list", "--server", "http://h:7788", "--server-token", "t"]).unwrap();
        assert_eq!(c.server.as_deref(), Some("http://h:7788"));
        assert_eq!(c.server_token.as_deref(), Some("t"));
        let c = cli(&["--server=h:7788", "stop", "-l", "env=dev"]).unwrap();
        assert_eq!(c.server.as_deref(), Some("h:7788"));
        let c = cli(&["--context", "lab", "list"]).unwrap();
        assert_eq!(c.context.as_deref(), Some("lab"));
    }

    /// `kube cluster token rotate --server-secret` (it was `--server`) must not clash with the global `--server URL`: the two
    /// shared the argument id `server`, and clap panicked while reading the globals on every `token rotate`.
    #[test]
    fn kube_apple_token_rotate_does_not_clash_with_the_global_server_flag() {
        for flags in [
            &["--agent"][..],
            &["--server-secret"],
            &["--agent", "--server-secret"],
        ] {
            let mut args = vec!["kube", "apple", "token", "rotate", "dev"];
            args.extend_from_slice(flags);
            let c = cli(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
            assert!(
                c.server.is_none(),
                "{args:?} must not set the global --server URL"
            );
        }
        let c = cli(&[
            "--server",
            "http://h:7788",
            "kube",
            "apple",
            "token",
            "rotate",
            "dev",
            "--agent",
        ])
        .unwrap();
        assert_eq!(c.server.as_deref(), Some("http://h:7788"));
    }

    #[test]
    fn template_subcommands_parse() {
        let id = Uuid::nil().to_string();
        assert!(matches!(
            cli(&["vm-template", "save", "small", "--from-vm", &id])
                .unwrap()
                .command,
            Command::VmTemplate {
                command: TemplateCommand::Save {
                    from_vm: Some(_),
                    spec: None,
                    ..
                }
            }
        ));
        assert!(cli(&["vm-template", "save", "small"]).is_err());
        assert!(
            cli(&[
                "vm-template",
                "save",
                "s",
                "--spec",
                "a.json",
                "--from-vm",
                &id
            ])
            .is_err()
        );
        assert!(matches!(
            cli(&["vm-template", "create", "small", "web-1", "--label", "env=dev", "--label", "t=x"])
                .unwrap()
                .command,
            Command::VmTemplate { command: TemplateCommand::Create { labels, .. } } if labels.len() == 2
        ));
        assert!(
            cli(&[
                "vm-template",
                "create",
                "small",
                "web-1",
                "--label",
                "novalue"
            ])
            .is_err()
        );
    }

    #[test]
    fn context_subcommands_parse() {
        assert!(matches!(
            cli(&["context", "add", "lab", "--server", "http://h:7788"])
                .unwrap()
                .command,
            Command::Context {
                command: ContextCommand::Add { token: None, .. }
            }
        ));
        assert!(cli(&["context", "add", "lab"]).is_err());
        for sub in ["list", "current", "unset"] {
            assert!(cli(&["context", sub]).is_ok(), "{sub}");
        }
        assert!(matches!(
            cli(&["context", "use", "lab"]).unwrap().command,
            Command::Context { command: ContextCommand::Use { name } } if name == "lab"
        ));
    }
}

#[cfg(test)]
mod agent_session_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn agent_run_and_exec_parse() {
        assert!(matches!(
            parse(&["agent", "run", "codex", "--repo", "https://x/y", "--allow", "a.b", "--allow", "c.d"]),
            Command::Agent { command: agent_session::AgentCommand::Run { agent, allow, .. } }
                if agent == "codex" && allow.len() == 2
        ));
        let id = Uuid::nil();
        assert!(matches!(
            parse(&["agent", "exec", &id.to_string(), "--timeout-seconds", "5", "ls", "-la"]),
            Command::Agent { command: agent_session::AgentCommand::Exec { timeout_seconds: Some(5), command, .. } }
                if command == vec!["ls".to_string(), "-la".to_string()]
        ));
        assert!(Cli::try_parse_from(["fluxvm", "agent", "restore", &id.to_string()]).is_err());
        assert!(matches!(
            parse(&["agent", "fork", &id.to_string(), "--count", "4"]),
            Command::Agent {
                command: agent_session::AgentCommand::Fork { count: 4, .. }
            }
        ));
    }
}

#[cfg(test)]
mod speculate_density_cli_tests {
    use super::*;

    fn parse(args: &[&str]) -> Command {
        let mut full = vec!["fluxvm"];
        full.extend_from_slice(args);
        Cli::try_parse_from(full).unwrap().command
    }

    #[test]
    fn sandbox_speculate_and_changeset_commands_parse() {
        let id = Uuid::nil();
        let cs = Uuid::new_v4();
        let Command::Sandbox {
            command:
                SandboxCommand::Speculate {
                    id: parsed,
                    paths,
                    ttl_seconds,
                    command,
                    ..
                },
        } = parse(&[
            "sandbox",
            "speculate",
            &id.to_string(),
            "--path",
            "/work",
            "--ttl-seconds",
            "120",
            "make",
            "build",
        ])
        else {
            panic!("expected SandboxCommand::Speculate");
        };
        assert_eq!(parsed, id);
        assert_eq!(paths, vec!["/work".to_string()]);
        assert_eq!(ttl_seconds, Some(120));
        assert_eq!(command, vec!["make".to_string(), "build".to_string()]);

        let Command::Sandbox {
            command: SandboxCommand::Apply { id: parsed, cs: c },
        } = parse(&["sandbox", "apply", &id.to_string(), &cs.to_string()])
        else {
            panic!("expected SandboxCommand::Apply");
        };
        assert_eq!((parsed, c), (id, cs));
    }

    #[test]
    fn balloon_and_memory_parse() {
        let id = Uuid::nil();
        let Command::Balloon {
            id: parsed,
            set_mib,
        } = parse(&["balloon", &id.to_string(), "--set-mib", "256"])
        else {
            panic!("expected Command::Balloon");
        };
        assert_eq!((parsed, set_mib), (id, Some(256)));
        let Command::Memory { id: parsed } = parse(&["memory", &id.to_string()]) else {
            panic!("expected Command::Memory");
        };
        assert_eq!(parsed, id);
    }
}

/// `--ready` for `fork-vm`: the JSON form of `fluxvm_scheduler::fork::ForkReady`.
fn parse_fork_ready(s: &str) -> anyhow::Result<serde_json::Value> {
    use serde_json::json;
    let port = |p: &str| -> anyhow::Result<u16> {
        p.parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| anyhow::anyhow!("--ready port must be 1..=65535, got {p:?}"))
    };
    Ok(match s {
        "running" | "agent" | "exec" => json!(s),
        _ if s.starts_with("tcp:") => json!({"tcp": port(&s[4..])?}),
        _ if s.starts_with("http:") => {
            let rest = &s[5..];
            let (p, path) = match rest.find('/') {
                Some(i) => (&rest[..i], &rest[i..]),
                None => (rest, "/"),
            };
            json!({"http": {"port": port(p)?, "path": path}})
        }
        _ => anyhow::bail!(
            "--ready is running, agent, exec, tcp:<port> or http:<port>[/path], got {s:?}"
        ),
    })
}

#[cfg(test)]
mod fork_ready_tests {
    use super::parse_fork_ready;
    use serde_json::json;

    #[test]
    fn ready_forms_parse() {
        assert_eq!(parse_fork_ready("exec").unwrap(), json!("exec"));
        assert_eq!(parse_fork_ready("tcp:5432").unwrap(), json!({"tcp": 5432}));
        assert_eq!(
            parse_fork_ready("http:8080/health").unwrap(),
            json!({"http": {"port": 8080, "path": "/health"}})
        );
        assert_eq!(
            parse_fork_ready("http:80").unwrap(),
            json!({"http": {"port": 80, "path": "/"}})
        );
        for bad in ["soon", "tcp:", "tcp:0", "tcp:70000", "http:x"] {
            assert!(parse_fork_ready(bad).is_err(), "{bad}");
        }
    }
}

/// `--label key=value` pairs.
fn parse_labels(labels: &[String]) -> anyhow::Result<std::collections::BTreeMap<String, String>> {
    labels
        .iter()
        .map(|l| {
            l.split_once('=')
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .ok_or_else(|| anyhow::anyhow!("--label wants key=value, got {l:?}"))
        })
        .collect()
}

/// The fork-spec JSON the `fork-vm` and `branch start` flags describe.
#[allow(clippy::too_many_arguments)]
fn fork_body(
    count: u32,
    prefix: Option<String>,
    identity: Option<String>,
    network: Option<String>,
    parallel: Option<u8>,
    ready: Option<String>,
    ready_timeout: Option<u32>,
    hooks: &[String],
) -> anyhow::Result<serde_json::Value> {
    use serde_json::json;
    let mut body = json!({"count": count});
    if let Some(p) = prefix {
        body["name_prefix"] = json!(p);
    }
    if let Some(i) = identity {
        body["identity"] = json!(i);
    }
    if let Some(n) = network {
        body["network"] = json!(n);
    }
    if let Some(p) = parallel {
        body["parallelism"] = json!(p);
    }
    if let Some(r) = ready {
        body["ready"] = parse_fork_ready(&r)?;
    }
    if let Some(t) = ready_timeout {
        body["ready_timeout_seconds"] = json!(t);
    }
    if !hooks.is_empty() {
        body["hooks"] = json!(
            hooks
                .iter()
                .map(|h| h.split_whitespace().collect::<Vec<_>>())
                .collect::<Vec<_>>()
        );
    }
    Ok(body)
}

#[cfg(test)]
mod branch_cli_tests {
    use super::{fork_body, parse_labels};
    use serde_json::json;

    #[test]
    fn labels_and_the_start_body_are_built_from_flags() {
        let l = parse_labels(&["a=1".into(), "team=x=y".into()]).unwrap();
        assert_eq!(l["a"], "1");
        assert_eq!(l["team"], "x=y");
        assert!(parse_labels(&["nokey".into()]).is_err());
        let b = fork_body(
            2,
            Some("w".into()),
            Some("preserve".into()),
            None,
            Some(4),
            Some("tcp:22".into()),
            Some(30),
            &["touch /tmp/x".into()],
        )
        .unwrap();
        assert_eq!(
            b,
            json!({"count": 2, "name_prefix": "w", "identity": "preserve", "parallelism": 4,
                   "ready": {"tcp": 22}, "ready_timeout_seconds": 30, "hooks": [["touch", "/tmp/x"]]})
        );
    }
}

#[cfg(test)]
mod kube_wiring_cli_tests {
    use super::*;

    /// The whole command tree is too deep for a test thread's default stack.
    fn parse(args: &'static [&'static str]) -> Result<(), clap::error::ErrorKind> {
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                Cli::try_parse_from(std::iter::once("fluxctl").chain(args.iter().copied()))
                    .map(|_| ())
                    .map_err(|e| e.kind())
            })
            .unwrap()
            .join()
            .unwrap()
    }

    #[test]
    fn drain_and_uncordon() {
        assert!(parse(&["kube", "drain", "n1", "--cluster", "dev", "--yes"]).is_ok());
        assert!(parse(&["kube", "uncordon", "n1", "--dry-run"]).is_ok());
        assert!(parse(&["kube", "drain"]).is_err());
        assert!(parse(&["kube", "drain", "n1", "--dry-run", "--yes"]).is_err());
    }

    #[test]
    fn lan_forward() {
        assert!(parse(&["kube", "lan", "forward", "--interface", "en0"]).is_ok());
        assert!(
            parse(&[
                "kube",
                "lan",
                "forward",
                "--interface",
                "en0",
                "--name",
                "dev",
                "--yes"
            ])
            .is_ok()
        );
        // The interface is never implied, and there is no way to expose Services or to persist the relay.
        assert!(parse(&["kube", "lan", "forward"]).is_err());
        assert!(
            parse(&[
                "kube",
                "lan",
                "forward",
                "--interface",
                "en0",
                "--service",
                "8080"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "kube",
                "lan",
                "forward",
                "--interface",
                "en0",
                "--dry-run",
                "--yes"
            ])
            .is_err()
        );
    }

    #[test]
    fn resolver() {
        assert!(parse(&["kube", "resolver", "install", "--name", "dev"]).is_ok());
        assert!(parse(&["kube", "resolver", "remove", "--yes"]).is_ok());
        assert!(parse(&["kube", "resolver", "status", "--json"]).is_ok());
        assert!(parse(&["kube", "resolver", "install", "--force"]).is_err());
        assert!(parse(&["kube", "resolver", "remove", "--dry-run", "--yes"]).is_err());
    }

    #[test]
    fn kairon_auto_is_opt_in() {
        assert!(parse(&["kube", "kairon", "auto"]).is_ok());
        assert!(parse(&["kube", "kairon", "auto", "--name", "dev", "--yes"]).is_ok());
        assert!(parse(&["kube", "kairon", "auto", "--dry-run", "--yes"]).is_err());
        // Creating a cluster takes no Kairon flag.
        assert!(parse(&["kube", "up", "--with-kairon"]).is_err());
    }

    #[test]
    fn kube_cluster_takes_kubeza_as_an_opt_in() {
        let ok: [&[&str]; 2] = [
            &[
                "kube",
                "cluster",
                "create",
                "x",
                "--distro",
                "kubeza",
                "--kubeza-bundle",
                "/b",
            ],
            &["kube", "cluster", "join", "x", "--kubeza-bundle", "/b"],
        ];
        for args in ok {
            assert!(parse(args).is_ok(), "{args:?}");
        }
        let bad: [&[&str]; 2] = [
            &["kube", "cluster", "create", "x", "--distro", "rke2"],
            &[
                "kube",
                "cluster",
                "create",
                "x",
                "--kubeza-bundle",
                "/b",
                "--binary",
                "/k3s",
            ],
        ];
        for args in bad {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn unwired_pieces_have_no_command() {
        for args in [
            &["kube", "provision"][..],
            &["kube", "route", "--persist"],
            &["kube", "up", "--distro", "kubeza"],
            &["kube", "kairon", "mac-node"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }
}

#[cfg(test)]
mod help_secrets {
    use super::*;
    use clap::CommandFactory;

    /// Environment variables whose value `--help` may print: none of them can hold a secret.
    const PUBLIC_ENV: &[&str] = &[
        "STUDIO_EXPOSE",
        "STUDIO_HOST",
        "CENTRAL_URL",
        "FLUXCTL_CONTEXT",
        "FLUXCTL_OUTPUT",
        "FLUXMESH_ACME_ACCOUNT_KEY",
        "FLUXMESH_ACME_MARKER",
        "FLUXMESH_CATALOG",
        "FLUXMESH_CHALLENGE_DIR",
        "FLUXMESH_ENROLL_NONCES",
        "FLUXMESH_ENROLL_SECRET",
        "FLUXMESH_KEY",
        "FLUXMESH_KEYDIST",
        "FLUXMESH_PUBLIC_CONFIG",
        "FLUXMESH_SHARE_SECRET",
        "FLUXMESH_STATE",
        "FLUXMESH_TLS_CERT",
        "FLUXMESH_TLS_KEY",
        "FLUXVM_CONFIG",
        "FLUXVM_FLEET_INVENTORY",
        "FLUXVM_LISTEN",
        "FLUXVM_STATE_DIR",
        "FLUXVM_URL",
    ];

    fn leaking(cmd: &clap::Command, path: &str, out: &mut Vec<String>) {
        for arg in cmd.get_arguments() {
            if let Some(env) = arg.get_env().and_then(|e| e.to_str())
                && !arg.is_hide_env_values_set()
                && !PUBLIC_ENV.contains(&env)
            {
                out.push(format!("{path} --{} [env: {env}]", arg.get_id()));
            }
        }
        for sub in cmd.get_subcommands() {
            leaking(sub, &format!("{path} {}", sub.get_name()), out);
        }
    }

    #[test]
    fn help_never_prints_a_secret_from_the_environment() {
        // The clap tree needs more stack than a test thread has.
        let out = std::thread::Builder::new()
            .stack_size(32 * 1024 * 1024)
            .spawn(|| {
                let mut out = Vec::new();
                leaking(&Cli::command(), "fluxctl", &mut out);
                out
            })
            .unwrap()
            .join()
            .unwrap();
        assert!(
            out.is_empty(),
            "--help would print the value of these. Add `hide_env_values = true` to a flag that can hold a secret, or list \
         its variable in PUBLIC_ENV if it cannot:\n{}",
            out.join("\n")
        );
    }
}

#[cfg(test)]
mod root_help_tests {
    #[test]
    fn root_help_lists_every_command() {
        use clap::CommandFactory;
        let cmd = super::Cli::command();
        let grouped = super::styles::after_help();
        let more = super::styles::other_commands(&cmd, &grouped);
        for name in ["sandbox", "mac", "kube"] {
            assert!(
                more.contains(&format!("\n  {name} ")),
                "{name} is missing:\n{more}"
            );
        }
        assert!(
            !more.contains("\n  create "),
            "a grouped command is listed twice"
        );
    }
}
