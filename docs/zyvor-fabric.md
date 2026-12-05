# Using FluxVM through zyvor-fabric

[zyvor-fabric](https://github.com/zyvorai/zyvorai-fabric) is the other primary consumer of FluxVM, and the older/more
direct of the two integrations: unlike Ragnarok's Kubernetes CRD approach (see
[ragnarok.md](ragnarok.md)), zyvor-fabric talks straight to a host's `fluxctl serve` REST API
(`backend/crates/fluxvm-driver` + `fluxvm-client` hand-mirror FluxVM's own DTOs rather than
depending on this crate directly — see zyvor-fabric's `docs/guides/vm-drivers/fluxvm.md`), the same
API documented in [api.md](api.md). Fabric's VM lifecycle is FluxVM-only (`driver.fluxvm_url`);
there is no `machinectl` / systemd-machined backend.

## Getting zyvor-fabric

**No packaged zyvor-fabric build can be downloaded today.** Neither this repository's
[releases page](https://github.com/zyvorai/zyvor-fluxvm/releases) nor
[zyvorai-fabric](https://github.com/zyvorai/zyvorai-fabric) carries one. Take the source and its instructions from that
repository, or ask [sales@zyvor.dev](mailto:sales@zyvor.dev) about an evaluation build.
