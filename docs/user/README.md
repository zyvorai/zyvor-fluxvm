# FluxVM user documentation

Task-oriented guides. FluxVM is a VM control plane with one REST API and CLI over QEMU/KVM, Cloud Hypervisor, Firecracker
and the in-tree hypervisor on Linux, and Virtualization.framework (`vz`) on a Mac. Linux has prebuilt releases (the newest is
v0.4.35); there is no prebuilt macOS engine package. Start from [getting started](../getting-started.md) or the [install guide](../install.md).

| You want to… | Open |
|--------------|------|
| Boot your first VM | [Getting started](getting-started.md) |
| Day-to-day recipes | [Workflows](workflows.md) · [Using the CLI and API](using-the-dashboard.md) |
| Configure backends, storage, auth | [Configuration](configuration.md) |
| Deploy: systemd, ports, host prep | [Admin basics](admin-basics.md) |
| Get ready for production | [PRODUCTION.md](../PRODUCTION.md) · [tutorials](../tutorials/production/README.md) |
| Run as a Kubernetes DaemonSet | [Kubernetes deployment](kubernetes-deployment.md) |
| Use with Ragnarok (UI and SSO) | [Ragnarok integration](ragnarok-integration.md) |
| Build a custom OS image | [Building custom OS images](build-image-tutorial.md) · [Windows golden images](../windows-golden.md) |
| Network and service policy | [network-policy tutorials](../tutorials/network-policy/README.md) · [Service Fabric tutorial](../tutorials/service-fabric/README.md) |
| MicroVMs on Kubernetes | [MicroVM tutorials](../tutorials/microvm/README.md) |
| Secure Containers (containerd RuntimeClass) | [secure-containers.md](../secure-containers.md) |
| See what it is used for | [Use cases](use-cases.md) |
| Find a topic | [Page index](PAGE_INDEX.md) · [page guides](pages/README.md) |

[Product page](https://zyvor.dev/fluxvm) · [GitHub](https://github.com/zyvorai/zyvor-fluxvm)
