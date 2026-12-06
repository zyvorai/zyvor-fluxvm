# An agent's loop in a safe, forkable sandbox on a Mac

`run.sh` plays the loop a coding agent runs, against a local FluxVM daemon on Apple silicon, with real timings:

1. an **offline sandbox** (no network device, only `lo`) holds a small Python project whose test fails;
2. it is **forked into four running copies** that share the parent's memory snapshot;
3. each copy applies a **different fix** and runs the tests, **in parallel**;
4. the copy whose tests pass is kept and its diff printed; the other copies and the parent are deleted.

```bash
fluxctl service install            # or: fluxctl serve
examples/agent-sandbox-demo/run.sh # FLUXVM_URL / FLUXVM_TOKEN if the daemon has auth
```

The "agent" is four fixed candidate patches so the run is deterministic. Each step is one MCP tool, so a model can do
the same through `fluxctl mcp serve --allow-write` (see [docs/mcp.md](../../docs/mcp.md)): `sandbox_create` (with
`offline`), `sandbox_exec`, `vm_fork`, `sandbox_exec` per copy, `vm_delete`.

## What it measured

On an Apple M4 mini (16 GB, macOS 27.2), `debian-13` guest, daemon on loopback, two runs:

| Step | Time |
|---|---|
| Offline `standard` sandbox ready | 4.4 s, 4.5 s |
| Fork into 4 running copies | 4.0 s, 3.4 s (parent snapshot 0.65-0.68 s, slowest child 2.7-3.3 s) |
| Four fixes applied and tested in parallel | 0.3 s, 0.3 s |
| Result | attempt 1 passes, 2-4 fail, in both runs |

## What you need to know before relying on it

- **Only a sandbox with no NAT can be forked.** A default sandbox sits on the Mac's NAT, and its children would share the
  parent's MAC and address, so the daemon refuses (`400`). `offline: true` (or `apple.usernet` with no port forwards) is
  forkable. That is also the safer shape for an agent.
- **Check the children's identity.** The demo forks with `"identity": "best-effort"`, which keeps a child even when a reset
  fails. In the measured runs above nothing was reset (`identity.via: none, applied: []`), so all four copies carried the
  parent's hostname, machine ID and SSH host keys. Since then an offline sandbox can be reset over SSH through vsock where
  the guest listens there (systemd 256+, such as Debian 13), and each child gets its own machine ID; the demo has not been
  re-measured. Read `identity.applied` in the fork reply, and use the default `identity: unique` when copies must be
  distinct ([child identity reset](../../docs/fork-and-restore.md#child-identity-reset)).
- **The first sandbox on a fresh daemon was slow:** 61 s with an empty state directory (image preparation and a cold
  boot), against 4.5 s afterwards. Warm the daemon (or `fluxctl sandbox warm --count N`) before timing anything.
- Memory per sandbox is measured separately: [docs/agent-density.md](../../docs/agent-density.md).

## A local model, with no network card

`local-model.sh` shows the other half of the privacy story: a sandbox with **no network device** (only `lo`) that still
reaches an OpenAI-compatible server on the Mac. Prefer **`host_gpu: true`** (0.4.10+): the daemon installs the vsock
forwarder, sets guest `OPENAI_BASE_URL`, and talks to `[apple].host_infer_port` (default 8080). See
[docs/host-inference.md](../../docs/host-inference.md). Manual `apple.vsock_services` still works for older daemons.

```bash
llama-server -m model.gguf --port 8080 &        # or mlx_lm.server --port 8080
# or: fluxctl infer serve --stand-in
examples/agent-sandbox-demo/local-model.sh
STAND_IN=1 examples/agent-sandbox-demo/local-model.sh   # no model: a stub server, proves the path not inference
```

Verified on the M4 twice: with `STAND_IN=1`, and with a real model, `llama-server` (llama.cpp build 11146) serving
`SmolLM2-135M-Instruct-Q8_0.gguf` (145 MB, a deliberately tiny model, so its answers are weak): `/v1/models` and a real chat
completion came back through the relay and the guest's internet was still `unreachable`. That run took 59 s end to end on
a fresh state directory, mostly the cold sandbox boot. The script never downloads a model. The relay adds no
authentication, so the model server sees every request from the guest.
