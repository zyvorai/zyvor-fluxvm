// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use fluxvm_microvm::{
    capacity, controller, convert,
    crd::{GuestImage, MicroVM, MicroVMJob, MicroVMPool},
    fluxvm_client::FluxVMClient,
    guest_images, jobs, node_agent, pools,
};
use kube::CustomResourceExt;

#[derive(Parser)]
#[command(
    name = "fluxvm-microvm",
    about = "FluxVM MicroVM — Kubernetes-native MicroVM compute (not KubeVirt)"
)]
struct Cli {
    #[arg(long)]
    print_crd: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Controller {
        #[arg(long, env = "MICROVM_REQUEST_KVM")]
        request_kvm: bool,
        #[arg(long, env = "MICROVM_CONVERT")]
        convert: bool,
    },
    NodeAgent {
        #[arg(long, env = "MICROVM_KVM_SLOTS", default_value_t = 0)]
        kvm_slots: u32,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    // rustls 0.23: select a process-wide CryptoProvider before any TLS client.
    #[allow(deprecated)] // ring on purpose: changing the TLS provider is not a lint fix
    let _ = rustls::crypto::ring::default_provider().install_default();
    tracing_subscriber::fmt::init();
    let cli = Cli::parse();
    if cli.print_crd {
        let crds = vec![
            serde_json::to_value(MicroVM::crd())?,
            serde_json::to_value(MicroVMJob::crd())?,
            serde_json::to_value(MicroVMPool::crd())?,
            serde_json::to_value(GuestImage::crd())?,
        ];
        println!("{}", serde_json::to_string_pretty(&crds)?);
        return Ok(());
    }
    let client = kube::Client::try_default()
        .await
        .context("connecting to Kubernetes")?;
    match cli.command.unwrap_or(Command::Controller {
        request_kvm: false,
        convert: false,
    }) {
        Command::Controller {
            request_kvm,
            convert: do_convert,
        } => {
            spawn_metrics();
            let c1 = client.clone();
            let c2 = client.clone();
            let cluster = tokio::spawn(async move { controller::run(c1, request_kvm).await });
            let job = tokio::spawn(async move { jobs::run(c2).await });
            if do_convert {
                let c3 = client.clone();
                tokio::spawn(async move { convert::run(c3).await });
            }
            let _ = tokio::join!(cluster, job);
        }
        Command::NodeAgent { kvm_slots } => {
            spawn_metrics();
            let node_name = std::env::var("NODE_NAME").context("NODE_NAME is required")?;
            let base_url =
                std::env::var("FLUXVM_URL").unwrap_or_else(|_| "http://127.0.0.1:7788".into());
            let token = std::env::var("FLUXVM_TOKEN").ok();
            if kvm_slots > 0
                && let Err(e) = capacity::advertise(&client, &node_name, kvm_slots).await
            {
                tracing::warn!(error = %e, "failed to advertise fluxvm.dev/kvm");
            }
            let fluxvm = FluxVMClient::new(base_url, token);
            let c1 = client.clone();
            let f1 = fluxvm.clone();
            let n1 = node_name.clone();
            let agent = tokio::spawn(async move { node_agent::run(c1, f1, n1).await });
            let c2 = client.clone();
            let images = tokio::spawn(async move { guest_images::run(c2).await });
            let pools_h = tokio::spawn(async move { pools::run(client, fluxvm, node_name).await });
            let _ = tokio::join!(agent, images, pools_h);
        }
    }
    Ok(())
}

fn spawn_metrics() {
    let addr = std::env::var("MICROVM_METRICS_ADDR").unwrap_or_else(|_| "127.0.0.1:9108".into());
    if addr.is_empty() || addr == "off" {
        return;
    }
    tokio::spawn(async move {
        if let Err(e) = fluxvm_microvm::metrics::serve(&addr).await {
            tracing::warn!(error = %e, "MicroVM metrics server stopped");
        }
    });
}

#[cfg(test)]
mod help_secrets {
    use super::*;
    use clap::CommandFactory;

    /// Environment variables whose value `--help` may print: none of them can hold a secret.
    const PUBLIC_ENV: &[&str] = &[
        "MICROVM_CONVERT",
        "MICROVM_KVM_SLOTS",
        "MICROVM_REQUEST_KVM",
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
        leaking(&Cli::command(), "fluxvm-microvm", &mut out);
        assert!(
            out.is_empty(),
            "--help would print the value of these. Add `hide_env_values = true` to a flag that can hold a secret, or list \
         its variable in PUBLIC_ENV if it cannot:\n{}",
            out.join("\n")
        );
    }
}
