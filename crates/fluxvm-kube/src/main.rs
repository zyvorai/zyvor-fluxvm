// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use anyhow::{Context, Result};
use clap::Parser;
use fluxvm_kube::{controller, crd::DisposableVm, fluxvm_client::FluxVMClient, placement};
use kube::CustomResourceExt;

#[derive(Parser)]
#[command(
    name = "fluxvm-kube",
    about = "DisposableVm CRD operator for Zyvor FluxVM"
)]
struct Cli {
    /// Emit the CRD JSON to stdout and exit.
    #[arg(long)]
    print_crd: bool,
    /// Run the thin cluster placer (fills empty spec.node) instead of the
    /// node-local reconciler. Run at most one elected instance with this flag.
    #[arg(long, env = "ENABLE_PLACEMENT")]
    enable_placement: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    #[allow(deprecated)] // ring on purpose: changing the TLS provider is not a lint fix
    let _ = rustls::crypto::ring::default_provider().install_default();
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();

    if cli.print_crd {
        let crd = DisposableVm::crd();
        println!("{}", serde_json::to_string_pretty(&crd)?);
        return Ok(());
    }

    let client = kube::Client::try_default().await.context(
        "connecting to Kubernetes (reads KUBECONFIG, or in-cluster config when run as a pod)",
    )?;

    if cli.enable_placement {
        placement::run(client).await;
        return Ok(());
    }

    let node_name = std::env::var("NODE_NAME")
        .context("NODE_NAME env var is required — the node name this operator instance's spec.node filter matches against")?;
    let base_url = std::env::var("FLUXVM_URL").unwrap_or_else(|_| "http://127.0.0.1:7788".into());
    let token = std::env::var("FLUXVM_TOKEN").ok();

    let fluxvm = FluxVMClient::new(base_url, token);
    controller::run(client, fluxvm, node_name).await;
    Ok(())
}

#[cfg(test)]
mod help_secrets {
    use super::*;
    use clap::CommandFactory;

    /// Environment variables whose value `--help` may print: none of them can hold a secret.
    const PUBLIC_ENV: &[&str] = &["ENABLE_PLACEMENT"];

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
        leaking(&Cli::command(), "fluxvm-kube", &mut out);
        assert!(
            out.is_empty(),
            "--help would print the value of these. Add `hide_env_values = true` to a flag that can hold a secret, or list \
         its variable in PUBLIC_ENV if it cannot:\n{}",
            out.join("\n")
        );
    }
}
