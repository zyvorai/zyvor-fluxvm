// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::{net::SocketAddr, path::PathBuf, time::Duration};

#[derive(Parser)]
#[command(
    name = "fluxvm-agent",
    about = "Distributed node-agent + fleet registry for multi-host Zyvor FluxVM"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

// A clap subcommand enum: one variant per subcommand, built once at start-up.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum Command {
    /// Run the central fleet registry + create/list/delete proxy.
    Central {
        #[arg(long, env = "LISTEN", default_value = "0.0.0.0:7799")]
        listen: String,
        /// Directory for `fleet-nodes.json` persistence.
        #[arg(
            long,
            env = "FLUXVM_AGENT_STATE_DIR",
            default_value = "/var/lib/fluxvm-agent"
        )]
        state_dir: PathBuf,
        /// Operator bearer token for `/fleet/*`. Omit it and central makes one on first start, keeps it in
        /// `<state-dir>/operator-token` (mode 0600) and prints it once; `--token` always wins and changes it.
        #[arg(long, env = "FLUXVM_AGENT_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Leave `/fleet/*` open with no token at all (lab only; the old behaviour of omitting `--token`).
        #[arg(long, env = "FLUXVM_AGENT_NO_AUTH", conflicts_with = "token")]
        no_auth: bool,
        /// Optional TLS certificate (PEM). Requires `--tls-key`.
        #[arg(long, env = "FLUXVM_AGENT_TLS_CERT")]
        tls_cert: Option<PathBuf>,
        /// Optional TLS private key (PEM).
        #[arg(long, env = "FLUXVM_AGENT_TLS_KEY")]
        tls_key: Option<PathBuf>,
        /// Seconds between ledger reconciles and lease-expiry checks against every node (0 turns the background
        /// pass off; `POST /fleet/reconcile` still runs one).
        #[arg(long, env = "FLUXVM_AGENT_RECONCILE_SECS", default_value = "60")]
        reconcile_secs: u64,
        /// Run highly available: several centrals share this Redis, one leads (docs/fleet-ha.md).
        #[arg(long, env = "FLUXVM_AGENT_HA_REDIS", hide_env_values = true)]
        ha_redis: Option<String>,
        /// Who may register nodes: `legacy` (the fleet token only; enrollment is off), `both` (the default while
        /// nodes migrate) or `enrolled` (only nodes with their own credential from `POST /fleet/enroll`; the fleet token
        /// can no longer register a node). See docs/fleet-enroll.md.
        #[arg(long, env = "FLUXVM_NODE_AUTH", default_value = "both")]
        node_auth: fluxvm_agent::central::NodeAuth,
        /// Name of the HA group (several fleets can share one Redis).
        #[arg(long, env = "FLUXVM_AGENT_HA_CLUSTER", default_value = "default")]
        ha_cluster: String,
        /// This central's URL as clients reach it; its identity in the leader election. Required with --ha-redis.
        #[arg(long, env = "FLUXVM_AGENT_ADVERTISE_URL")]
        advertise_url: Option<String>,
        /// Leader lock TTL: how long a dead leader blocks a takeover.
        #[arg(long, env = "FLUXVM_AGENT_HA_TTL_SECS", default_value = "10")]
        ha_ttl_secs: u64,
        /// A token that may only scrape `GET /metrics` (Prometheus), so the scraper does not need the fleet token.
        #[arg(long, env = "FLUXVM_AGENT_METRICS_TOKEN", hide_env_values = true)]
        metrics_token: Option<String>,
        /// Seconds between the metrics collector's samples of every node (graphs and `GET /metrics`).
        #[arg(long, env = "FLUXVM_AGENT_METRICS_INTERVAL_SECS", default_value = "15")]
        metrics_interval_secs: u64,
        /// Let machines ask to join by short code, and announce this central on the LAN (mDNS `_fluxvm-pair._tcp`) so
        /// they find it. Nothing is granted until an operator approves a request (docs/cluster-pairing.md).
        #[arg(long, env = "FLUXVM_PAIRING")]
        pairing: bool,
        /// With --pairing, accept requests but do not announce on the LAN (machines then use `--server`).
        #[arg(long, env = "FLUXVM_PAIRING_NO_ANNOUNCE")]
        pairing_no_announce: bool,
        /// The fleet's name as shown to a machine that finds it (default: this host's name).
        #[arg(long, env = "FLUXVM_PAIRING_NAME")]
        pairing_name: Option<String>,
        /// Console single sign-on (OpenID Connect). See docs/mac-cloud-tenancy.md.
        #[command(flatten)]
        sso: fluxvm_agent::central::SsoArgs,
        // ---- signup ----
        /// File with the Stripe secret key (`sk_live_…`, or a restricted `rk_…` key); turns on payments
        /// (docs/mac-cloud-billing.md). The `STRIPE_SECRET_KEY` environment variable can hold the key instead.
        #[arg(long, env = "STRIPE_SECRET_KEY_FILE")]
        stripe_secret_key_file: Option<PathBuf>,
        /// File with the signing secret (`whsec_…`) of the Stripe webhook endpoint `POST /stripe/webhook`. The
        /// `STRIPE_WEBHOOK_SECRET` environment variable can hold it instead.
        #[arg(long, env = "STRIPE_WEBHOOK_SECRET_FILE")]
        stripe_webhook_secret_file: Option<PathBuf>,
        /// Stripe API base URL (a local mock for testing). Stripe Checkout sends people back to `--public-url`
        /// (shared with single sign-on).
        #[arg(long, env = "STRIPE_API_BASE", default_value = fluxvm_agent::stripe::DEFAULT_API_BASE)]
        stripe_api_base: String,
        /// Where self-service sign-up confirmation mail goes: an `https://` URL that central POSTs JSON to
        /// (`{type, to, subject, text, link}`) and that sends the mail, or `log` to write the mail to this log (labs).
        /// Needs `--public-url` (the link's base). Without it sign-up cannot be opened while email confirmation is
        /// required (the policy default). See docs/mac-cloud-billing.md.
        #[arg(long, env = "FLUXVM_SIGNUP_MAIL_WEBHOOK", hide_env_values = true)]
        signup_mail_webhook: Option<String>,
        /// File with a secret that signs each mail webhook POST (`X-FluxVM-Signature: sha256=…`, HMAC-SHA256 of the body).
        #[arg(long, env = "FLUXVM_SIGNUP_MAIL_SECRET_FILE")]
        signup_mail_secret_file: Option<PathBuf>,
    },
    /// Run ephemeral GitHub Actions runners on fleet VMs: one VM per queued job, deleted when the job is done.
    /// See docs/github-actions-runners.md.
    GhaRunners {
        /// JSON config (GitHub owner/repos, fleet URL, runner pools).
        #[arg(long, env = "FLUXVM_GHA_CONFIG")]
        config: PathBuf,
    },
    /// Run a simulated Mac: an in-memory node API plus a heartbeat reporting Virtualization.framework capabilities.
    /// For trying the fleet (leases, tenants, overlays, the console) on any machine. Nothing boots.
    /// See docs/fleet-quickstart.md.
    SimNode {
        #[arg(long)]
        name: String,
        /// Central URL; with HA, a comma-separated list.
        #[arg(long, env = "CENTRAL_URL", default_value = "http://127.0.0.1:7799")]
        central: String,
        /// Where the simulated node API listens; port 0 picks a free one.
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: std::net::SocketAddr,
        #[arg(long, env = "FLUXVM_AGENT_TOKEN", hide_env_values = true)]
        token: Option<String>,
        #[arg(long, default_value = "12")]
        vcpus: u32,
        #[arg(long, default_value = "32")]
        memory_gib: u64,
        /// Report nested virtualization (an M3 or later Mac).
        #[arg(long)]
        nested: bool,
        #[arg(long = "label", value_parser = parse_label)]
        labels: Vec<(String, String)>,
        #[arg(long, default_value = "10")]
        interval_secs: u64,
        /// Write the overlay.json this Mac would get here (default: none, no overlay sync).
        #[arg(long)]
        overlay_config: Option<PathBuf>,
    },
    /// Run N simulated nodes against one central and report how it coped: heartbeat latency, failures, and whether
    /// every node ended up registered exactly once. Nothing boots. Exit status 1 when the run fails. See
    /// docs/fleet-scale.md.
    SimFleet {
        /// Central URL.
        #[arg(long, env = "CENTRAL_URL", default_value = "http://127.0.0.1:7799")]
        central: String,
        #[arg(long, env = "FLUXVM_AGENT_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// `legacy` (fleet token), `enrolled` (each node enrolls with --join-token first) or `mixed` (half and half).
        #[arg(long, default_value = "legacy")]
        mode: fluxvm_agent::sim_fleet::SimMode,
        /// Join token for the nodes that enroll (create one with `POST /fleet/enroll/tokens`, max_uses >= nodes).
        #[arg(long, env = "FLUXVM_AGENT_JOIN_TOKEN", hide_env_values = true)]
        join_token: Option<String>,
        #[arg(long, default_value = "100")]
        nodes: usize,
        /// Node `i` is named `<prefix>-<i, five digits>`.
        #[arg(long, default_value = "sf")]
        prefix: String,
        #[arg(long, default_value = "10")]
        interval_secs: u64,
        /// How long to keep heartbeating.
        #[arg(long, default_value = "30")]
        duration_secs: u64,
        /// Start every node's first beat at the same instant (a mass reboot) instead of spreading them over the
        /// interval.
        #[arg(long)]
        herd: bool,
        #[arg(long, default_value = "10")]
        request_timeout_secs: u64,
    },
    /// Run this node's heartbeat client, reporting to a central registry.
    Node {
        /// This node's name, as it'll appear in `POST /fleet/vms {"node": "..."}`.
        #[arg(long, env = "NODE_NAME")]
        name: String,
        /// Base URL of the `fluxvm-agent central` instance; with HA, a comma-separated list of every central (the
        /// heartbeat goes to whichever one leads).
        #[arg(long, env = "CENTRAL_URL")]
        central: String,
        /// Base URL THIS agent itself uses to reach its local `fluxvm
        /// serve` — almost always a loopback address.
        #[arg(long, env = "FLUXVM_URL", default_value = "http://127.0.0.1:7788")]
        fluxvm_url: String,
        /// Base URL the CENTRAL registry should use to reach this same
        /// `fluxctl serve` — must be this host's real, externally
        /// routable address when central runs elsewhere.
        #[arg(long, env = "ADVERTISE_URL")]
        advertise_url: Option<String>,
        #[arg(long, default_value = "10")]
        interval_secs: u64,
        /// Bearer token matching `fluxvm-agent central --token`.
        #[arg(long, env = "FLUXVM_AGENT_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Read the bearer token from this file instead (a systemd `LoadCredential=` path), so it never appears in
        /// argv or in the environment. Surrounding whitespace is trimmed.
        #[arg(long, env = "FLUXVM_AGENT_TOKEN_FILE", conflicts_with = "token")]
        token_file: Option<PathBuf>,
        /// Where this node keeps its id and, once enrolled, its credential (mode 0600). Default: `$STATE_DIRECTORY`,
        /// else /var/lib/fluxvm-agent. A token starting `fvjt_` is a join token: the node exchanges it for its own
        /// credential once and uses that afterwards.
        #[arg(long, env = "FLUXVM_AGENT_STATE_DIR")]
        state_dir: Option<PathBuf>,
        /// File holding the token the local daemon requires (an admin or operator token from its `[[auth.tokens]]`).
        /// Sent only to `--fluxvm-url`.
        #[arg(long, env = "FLUXVM_API_TOKEN_FILE")]
        fluxvm_token_file: Option<PathBuf>,
        /// Label this node reports on every heartbeat, as `key=value`.
        /// Repeatable. Lets `fluxctl fleet create --node-selector
        /// key=value` (or a plain `POST /fleet/vms` `"nodeSelector"`
        /// object) constrain automatic placement to nodes carrying it —
        /// e.g. `--label zone=us-east --label gpu=true`.
        #[arg(long = "label", value_parser = parse_label)]
        labels: Vec<(String, String)>,
        /// Do not write this Mac's overlay.json (private networks spanning Macs) from the fleet's allocation.
        #[arg(long)]
        no_overlay_sync: bool,
    },
}

/// Resolves on Ctrl-C or SIGTERM.
/// Announces this central as `_fluxvm-pair._tcp` so a machine running `fluxctl cluster pair` finds it. Best effort: a
/// network that blocks multicast only means the machine is told to pass `--server`.
fn announce_pairing(
    listen: SocketAddr,
    name: Option<String>,
    tls: bool,
) -> Option<fluxvm_core::mdns::Announcer> {
    let host = std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|h| h.trim().split('.').next().unwrap_or("").to_lowercase())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "fluxvm".into());
    let host_label: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let instance = name
        .unwrap_or_else(|| host.clone())
        .replace('.', " ")
        .chars()
        .take(60)
        .collect::<String>();
    let Some(ip) = fluxvm_core::mdns::local_ipv4() else {
        tracing::warn!("pairing: no LAN address found; machines must use --server");
        return None;
    };
    let svc = fluxvm_core::mdns::Service {
        instance,
        host: format!("{host_label}.local"),
        port: listen.port(),
        addrs: vec![ip],
        txt: [
            ("v".to_owned(), "1".to_owned()),
            (
                "scheme".to_owned(),
                if tls { "https" } else { "http" }.to_owned(),
            ),
        ]
        .into_iter()
        .collect(),
    };
    match fluxvm_core::mdns::Announcer::start(svc, fluxvm_core::mdns::PAIR_SERVICE) {
        Ok(a) => {
            tracing::info!(addr = %ip, port = listen.port(), "pairing on: announcing _fluxvm-pair._tcp on the LAN");
            Some(a)
        }
        Err(e) => {
            tracing::warn!(error = %e, "pairing: could not announce on the LAN; machines must use --server");
            None
        }
    }
}

/// Resolves on Ctrl-C or SIGTERM. The handlers are installed by this call, not when the future is first polled: a
/// signal that arrives once the server is answering must not meet the default action, which exits without saving.
fn shutdown_signal() -> impl std::future::Future<Output = ()> {
    use tokio::signal::unix::{Signal, SignalKind, signal};
    async fn recv(s: Option<Signal>) {
        match s {
            Some(mut s) => {
                s.recv().await;
            }
            None => std::future::pending().await,
        }
    }
    let interrupt = signal(SignalKind::interrupt()).ok();
    let terminate = signal(SignalKind::terminate()).ok();
    async move {
        tokio::select! {
            _ = recv(interrupt) => {}
            _ = recv(terminate) => {}
        }
    }
}

/// Parses one `--label key=value` argument. Splits on the FIRST `=` only,
/// so a value containing `=` (unusual, but not invalid) still round-trips.
fn parse_label(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.to_string(), v.to_string())),
        _ => Err(format!("expected key=value, got '{s}'")),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // reqwest, tokio-tungstenite and axum-server pull in both `ring` and `aws-lc-rs`, so rustls cannot pick a provider on its
    // own and `central --tls-cert` panicked at startup. Install one before anything opens a TLS connection or listener.
    #[allow(deprecated)] // ring on purpose: changing the TLS provider is not a lint fix
    let _ = rustls::crypto::ring::default_provider().install_default();
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();
    match cli.command {
        Command::Central {
            listen,
            state_dir,
            token,
            no_auth,
            tls_cert,
            tls_key,
            reconcile_secs,
            ha_redis,
            node_auth,
            ha_cluster,
            advertise_url,
            ha_ttl_secs,
            metrics_token,
            metrics_interval_secs,
            sso,
            pairing,
            pairing_name,
            pairing_no_announce,
            stripe_secret_key_file,
            stripe_webhook_secret_file,
            stripe_api_base,
            signup_mail_webhook,
            signup_mail_secret_file,
        } => {
            fluxvm_agent::central::set_node_auth(node_auth);
            fluxvm_agent::central::set_pairing(pairing);
            // `--public-url` is declared once (in the SSO flags) and used by Stripe Checkout too.
            let public_url = sso
                .public_url
                .as_deref()
                .map(|u| u.trim().trim_end_matches('/').to_owned())
                .filter(|u| !u.is_empty());
            fluxvm_agent::central::configure_metrics(fluxvm_agent::central::MetricsSettings {
                interval: Some(Duration::from_secs(metrics_interval_secs.max(1))),
                token: metrics_token,
            });
            let sso = sso.into_config()?;
            if sso.is_some() && no_auth {
                bail!(
                    "--oidc-issuer cannot be combined with --no-auth: every caller would be the operator"
                );
            }
            // The token was given on the command line (or the environment), as opposed to made here: standbys in an
            // HA group must be started with the same explicit one.
            let token_given = token.is_some();
            let token = match token {
                Some(t) => Some(t),
                None if no_auth => {
                    tracing::warn!("--no-auth: /fleet/* is open to anyone who can reach this port");
                    None
                }
                None => {
                    let (t, created) = fluxvm_agent::tenancy::default_operator_token(&state_dir)
                        .with_context(|| {
                            format!("creating the operator token in {}", state_dir.display())
                        })?;
                    let file = state_dir.join(fluxvm_agent::tenancy::OPERATOR_TOKEN_FILE);
                    if created {
                        // Printed with println! (not tracing): central's default log filter shows errors only.
                        println!("No --token given: generated the operator token (shown once).");
                        println!("  token: {t}");
                        println!("  stored in {} (mode 0600)", file.display());
                        println!("  change it with --token, or delete that file to get a new one");
                    } else {
                        println!("Using the operator token stored in {}", file.display());
                    }
                    Some(t)
                }
            };
            // ---- signup ----
            let secret = |file: Option<PathBuf>, var: &str| -> Result<Option<String>> {
                match file {
                    Some(f) => fluxvm_agent::stripe::read_secret_file(&f)
                        .map(Some)
                        .map_err(anyhow::Error::msg),
                    None => Ok(std::env::var(var).ok().filter(|v| !v.trim().is_empty())),
                }
            };
            if let Some(secret_key) = secret(stripe_secret_key_file, "STRIPE_SECRET_KEY")? {
                let webhook_secret = secret(stripe_webhook_secret_file, "STRIPE_WEBHOOK_SECRET")?;
                if webhook_secret.is_none() {
                    tracing::warn!(
                        "Stripe is on but no webhook secret is set: invoice status and saved payment methods are not updated"
                    );
                }
                if let Some(u) = &public_url
                    && !(u.starts_with("https://") || u.starts_with("http://"))
                {
                    bail!("--public-url must be an http(s) URL");
                }
                let cfg = fluxvm_agent::stripe::StripeConfig {
                    secret_key,
                    webhook_secret,
                    api_base: stripe_api_base,
                    public_url: public_url.clone(),
                };
                tracing::info!(mode = cfg.mode(), "Stripe payments on");
                fluxvm_agent::central::configure_stripe(cfg);
            }
            if let Some(url) = signup_mail_webhook
                .map(|u| u.trim().to_owned())
                .filter(|u| !u.is_empty())
            {
                if url != "log" && !(url.starts_with("https://") || url.starts_with("http://")) {
                    bail!("--signup-mail-webhook must be an http(s) URL, or `log`");
                }
                if url.starts_with("http://")
                    && !(url.starts_with("http://127.") || url.starts_with("http://localhost"))
                {
                    tracing::warn!(
                        "the sign-up mail webhook is plain http: confirmation links cross the network unencrypted"
                    );
                }
                let Some(base) = public_url.clone() else {
                    bail!(
                        "--signup-mail-webhook needs --public-url: it is the base of the confirmation link"
                    );
                };
                let secret = match signup_mail_secret_file {
                    Some(f) => Some(
                        fluxvm_agent::stripe::read_secret_file(&f).map_err(anyhow::Error::msg)?,
                    ),
                    None => None,
                };
                tracing::info!("sign-up confirmation mail on");
                fluxvm_agent::central::configure_mail(fluxvm_agent::central::MailConfig {
                    url,
                    secret,
                    public_url: base,
                });
            }
            let ha = match ha_redis {
                Some(url) => {
                    let Some(advertise_url) = advertise_url else {
                        bail!("--ha-redis needs --advertise-url (this central's own URL)");
                    };
                    if !token_given {
                        bail!(
                            "--ha-redis needs --token: standbys and the leader must share one fleet token"
                        );
                    }
                    Some(fluxvm_agent::ha::HaConfig {
                        store: fluxvm_agent::ha::HaStore::redis(&url, &ha_cluster).await?,
                        advertise_url,
                        ttl: Duration::from_secs(ha_ttl_secs.max(2)),
                    })
                }
                None => None,
            };
            let (app, ha_handle, registry_flush) = fluxvm_agent::central::router_with_flush(
                fluxvm_agent::central::CentralConfig {
                    state_dir,
                    token,
                    reconcile_interval: (reconcile_secs > 0)
                        .then(|| Duration::from_secs(reconcile_secs)),
                    ha,
                },
                sso,
            );
            // On Ctrl-C or SIGTERM (launchd, systemd, a rollout): hand the leader lock over, then save the registry (it is
            // written in the background, so nodes registered in the last few seconds are not on disk yet), then exit.
            let shutdown = shutdown_signal();
            tokio::spawn(async move {
                shutdown.await;
                if let Some(h) = ha_handle {
                    match h.release().await {
                        Ok(()) => tracing::info!("released the fleet leader lock"),
                        Err(e) => {
                            tracing::warn!(error = %e, "could not release the fleet leader lock")
                        }
                    }
                }
                registry_flush.flush().await;
                tracing::info!("saved the fleet registry");
                std::process::exit(0);
            });
            let addr: SocketAddr = listen
                .parse()
                .with_context(|| format!("parsing listen address {listen}"))?;
            // Kept alive until central exits; dropping it stops the announcement.
            let _announcer = if pairing && !pairing_no_announce {
                announce_pairing(addr, pairing_name, tls_cert.is_some())
            } else {
                None
            };
            match (tls_cert, tls_key) {
                (Some(cert), Some(key)) => {
                    let config = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key)
                        .await
                        .context("loading TLS cert/key")?;
                    tracing::info!(listen = %listen, tls = true, "fleet registry listening");
                    axum_server::bind_rustls(addr, config)
                        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
                        .await
                        .context("serving TLS")?;
                }
                (None, None) => {
                    let listener = tokio::net::TcpListener::bind(addr)
                        .await
                        .with_context(|| format!("binding {listen}"))?;
                    tracing::info!(listen = %listen, tls = false, "fleet registry listening");
                    axum::serve(
                        listener,
                        app.into_make_service_with_connect_info::<SocketAddr>(),
                    )
                    .await
                    .context("serving")?;
                }
                _ => bail!("both --tls-cert and --tls-key are required together"),
            }
        }
        Command::GhaRunners { config } => {
            let raw =
                std::fs::read(&config).with_context(|| format!("reading {}", config.display()))?;
            let cfg: fluxvm_agent::gha::GhaConfig = serde_json::from_slice(&raw)
                .with_context(|| format!("parsing {}", config.display()))?;
            fluxvm_agent::gha::run(cfg).await?;
        }
        Command::SimNode {
            name,
            central,
            listen,
            token,
            vcpus,
            memory_gib,
            nested,
            labels,
            interval_secs,
            overlay_config,
        } => {
            fluxvm_agent::sim::run(fluxvm_agent::sim::SimConfig {
                name,
                central_url: central,
                token,
                listen,
                host: fluxvm_agent::node::SimHost {
                    vcpus,
                    memory_mib: memory_gib.saturating_mul(1024),
                    nested_virtualization: nested,
                    vmnet: true,
                },
                labels: labels.into_iter().collect(),
                interval: Duration::from_secs(interval_secs.max(1)),
                overlay_config,
            })
            .await?;
        }
        Command::SimFleet {
            central,
            token,
            mode,
            join_token,
            nodes,
            prefix,
            interval_secs,
            duration_secs,
            herd,
            request_timeout_secs,
        } => {
            let report = fluxvm_agent::sim_fleet::run(fluxvm_agent::sim_fleet::SimFleetConfig {
                central_url: central,
                token,
                mode,
                join_token,
                nodes,
                prefix,
                interval: Duration::from_secs(interval_secs.max(1)),
                duration: Duration::from_secs(duration_secs.max(1)),
                start_jitter: !herd,
                request_timeout: Duration::from_secs(request_timeout_secs.max(1)),
            })
            .await?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            if !report.passed() {
                eprintln!("sim-fleet: FAILED (see the report above)");
                std::process::exit(1);
            }
        }
        Command::Node {
            name,
            central,
            fluxvm_url,
            advertise_url,
            interval_secs,
            token,
            token_file,
            state_dir,
            fluxvm_token_file,
            labels,
            no_overlay_sync,
        } => {
            if advertise_url
                .as_deref()
                .is_some_and(|u| u.trim().is_empty())
            {
                anyhow::bail!(
                    "--advertise-url (ADVERTISE_URL) is empty: set the address central should reach this node on"
                );
            }
            let token = match token_file {
                Some(file) => {
                    let t = std::fs::read_to_string(&file)
                        .with_context(|| format!("reading the token file {}", file.display()))?;
                    let t = t.trim().to_string();
                    anyhow::ensure!(!t.is_empty(), "the token file {} is empty", file.display());
                    Some(t)
                }
                None => token,
            };
            let fluxvm_token = match fluxvm_token_file {
                Some(file) => {
                    let t = std::fs::read_to_string(&file)
                        .with_context(|| format!("reading the token file {}", file.display()))?;
                    let t = t.trim().to_string();
                    anyhow::ensure!(!t.is_empty(), "the token file {} is empty", file.display());
                    Some(t)
                }
                None => None,
            };
            let advertise_url = advertise_url.unwrap_or_else(|| fluxvm_url.clone());
            fluxvm_agent::node::run(fluxvm_agent::node::NodeConfig {
                name,
                central_url: central,
                fluxvm_url,
                advertise_url,
                interval: Duration::from_secs(interval_secs.max(1)),
                token,
                fluxvm_token,
                labels: labels.into_iter().collect(),
                overlay_config: (!no_overlay_sync).then(fluxvm_apple::vznet::overlay_config_path),
                sim: None,
                state_dir,
            })
            .await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod help_secrets {
    use super::*;
    use clap::CommandFactory;

    /// Environment variables whose value `--help` may print: none of them can hold a secret.
    const PUBLIC_ENV: &[&str] = &[
        "ADVERTISE_URL",
        "CENTRAL_URL",
        "FLUXVM_AGENT_ADVERTISE_URL",
        "FLUXVM_AGENT_HA_CLUSTER",
        "FLUXVM_AGENT_HA_TTL_SECS",
        "FLUXVM_AGENT_METRICS_INTERVAL_SECS",
        "FLUXVM_AGENT_NO_AUTH",
        "FLUXVM_AGENT_RECONCILE_SECS",
        "FLUXVM_AGENT_STATE_DIR",
        "FLUXVM_AGENT_TLS_CERT",
        "FLUXVM_AGENT_TLS_KEY",
        "FLUXVM_AGENT_TOKEN_FILE",
        "FLUXVM_API_TOKEN_FILE",
        "FLUXVM_GHA_CONFIG",
        "FLUXVM_NODE_AUTH",
        "FLUXVM_OIDC_CLIENT_ID",
        "FLUXVM_OIDC_CLIENT_SECRET_FILE",
        "FLUXVM_OIDC_ISSUER",
        "FLUXVM_OIDC_PROVIDER_NAME",
        "FLUXVM_PAIRING",
        "FLUXVM_PAIRING_NAME",
        "FLUXVM_PAIRING_NO_ANNOUNCE",
        "FLUXVM_PUBLIC_URL",
        "FLUXVM_SESSION_HOURS",
        "FLUXVM_SIGNUP_MAIL_SECRET_FILE",
        "FLUXVM_SSO_OPERATORS",
        "FLUXVM_URL",
        "LISTEN",
        "NODE_NAME",
        "STRIPE_API_BASE",
        "STRIPE_SECRET_KEY_FILE",
        "STRIPE_WEBHOOK_SECRET_FILE",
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
        let mut out = Vec::new();
        leaking(&Cli::command(), "fluxvm-agent", &mut out);
        assert!(
            out.is_empty(),
            "--help would print the value of these. Add `hide_env_values = true` to a flag that can hold a secret, or list \
         its variable in PUBLIC_ENV if it cannot:\n{}",
            out.join("\n")
        );
    }
}
