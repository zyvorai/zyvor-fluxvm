# Glossary

Words these docs use, in plain language. Each entry says where to read more.

| Term | Meaning |
|---|---|
| **VM** (virtual machine, guest, machine) | A complete virtual computer run by FluxVM: its own kernel, disk and network. Studio calls it a *machine*. Started from a JSON spec or `fluxctl run`. |
| **Host** | The physical or virtual computer that runs FluxVM and its VMs. A VM is the *guest* of a host. (A *nested* host is a VM that itself runs VMs, as in the clean-room run.) |
| **Daemon** | The long-running process, `fluxctl serve`. It owns the REST API, Studio and the VMs of one host. Listens on `127.0.0.1:7788` by default. |
| **Node** | One host with a FluxVM daemon, as seen from a fleet or Studio ("this node"). A single machine is a one-node setup. |
| **Central** | `fluxvm-agent central`, the registry that places VMs across several nodes or Macs in a fleet (port 7799). Not needed for a single host. [Cluster quickstart](cluster-quickstart.md). |
| **Fleet** | Several nodes managed through one central. [Fleet install](fleet-install.md). |
| **Studio** | The web UI built into the daemon, at `/console/`. [Studio guide](studio-guide.md). |
| **Backend** | The virtual-machine monitor that actually runs a VM: QEMU, Cloud Hypervisor, Firecracker, the in-tree FluxVM hypervisor (Linux), or `vz` (Virtualization.framework, on a Mac). `"backend":"auto"` picks one. |
| **Spec** | The JSON that describes a VM (image, CPUs, memory, network, cloud-init, egress). [API contract](api.md#vm-json-contract). |
| **Image** | A disk to boot from: a qcow2 or raw cloud image, or a catalog entry. The base image is never modified; a VM uses a copy-on-write overlay. [Guest images](guest-images.md). |
| **Guest agent** | A small program inside the guest that lets `fluxctl exec`, `ping` and file copy work over vsock, with no SSH. A stock cloud image does not have it. |
| **vsock** | A host-to-guest socket that needs no network. The guest agent speaks over it. |
| **Egress policy** | What a VM may send **out**: modes `loopback` (default for user-mode guests: no internet), `allowlist`, `audit`, `open`. [QEMU egress](qemu-egress.md). |
| **User-mode networking** | QEMU's built-in NAT ("slirp"): easy, no bridge, outbound traffic goes through the QEMU process, so the egress policy applies. |
| **Network Fabric / dataplane** | The eBPF programs that filter and shape VM traffic on the host. Default on Linux; its objects live in `/usr/lib/fluxvm/bpf`. `/readyz` is red without them. [Network Fabric](network-fabric.md). |
| **Sandbox** | A short-lived, isolated VM (or container-in-a-VM) for running untrusted or agent-driven work, created from an image with rules. [Sandboxes](agent-sandbox-gaps.md), [OCI sandboxes](oci-sandboxes.md). |
| **Agent session** | A confined workspace for an AI agent with enforced file policy, a scoped token and an approval flow. [Agent sessions](agent-sessions-guide.md). |
| **Tenant** | A name that groups VMs and limits what a token or user can see. A user or token with `tenant = "team-a"` only works inside it. |
| **Role** | `admin` (can change things) or `read-only` (can list and read). Tokens and users have one. |
| **Token** | A long random secret that authenticates a script or program (`Authorization: Bearer ...`). Defined as `[[auth.tokens]]` in the config; `fluxctl token` (FluxVM 0.4.36 or newer; not yet released; on main) edits them. The value is shown once. [API tokens](studio-access.md#api-tokens). |
| **User / login** | A person's username and password for Studio, kept as an argon2id hash in the users file. `fluxctl user` (0.4.36 or newer; not yet released; on main). |
| **Session** | A browser sign-in after a password login: a signed cookie with an idle and a total timeout. Listed under *Access and audit, Your sessions*. A token has no session. [Sessions](studio-access.md#local-sign-in). |
| **Context** | A named remote daemon for `fluxctl` (`fluxctl context add lab --server ...`). |
| **Publish** | Making Studio and the API reachable beyond loopback behind TLS, with `fluxctl studio publish`. [Public access](public-access.md). |
| **TLS / mTLS** | Encryption for the connection; mTLS also checks a client certificate. [OIDC and mTLS](auth-oidc-mtls.md). |
| **eBPF object** | A compiled kernel program (`*.bpf.o`) the daemon loads for the dataplane and the QEMU egress filter. |
| **AppArmor profile** | A Linux security profile that confines `fluxctl` and the daemon. On Ubuntu it stops root reading files under `/home`. [AppArmor](install.md#apparmor). |
| **`/healthz`, `/readyz`** | Liveness (the process answers) and readiness (the dataplane and prerequisites are loaded). Both are open to anonymous callers. |
| **Doctor** | `fluxctl doctor`: is this host ready? A check and the fix for each problem. [Doctor](doctor.md). |
| **State directory** | `state_dir`, default `/var/lib/fluxvm`: VM records, disks, images, logs. [Back up the daemon](backup-daemon.md). |
| **Kairon** | A separate Zyvor product: Kubernetes-native VM orchestration that uses FluxVM as its engine. [Kairon on kube](kairon-on-kube.md). |
| **Veyron** | A separate Zyvor console product that can use Kairon and FluxVM as its VM backend. Not documented in this repository; see the [stack guide](stack-guide.md). |
| **Kubeza** | Zyvor's pinned k3s distribution (`zkube`), an opt-in distro for `fluxctl kube`. [Kubeza](kubeza-default.md). |
| **MCP** | Model Context Protocol: how an AI client (Claude Code, Codex, ...) calls FluxVM through `fluxctl mcp serve`. [MCP](mcp.md). |
