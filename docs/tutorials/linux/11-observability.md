# 11. Observability

**Goal:** answer "what is running, what happened, and who did it".

Keep the daemon from [chapter 10](10-daemon-api-studio.md) running and `FLUXVM_TOKEN` set. `top`, `df`, `usage`, `find`,
`netobs`, `healthz`, `readyz` and `metrics` need it. Without it you get a message such as
`healthz ... (is fluxctl serve running on listen?)` or `more: fluxctl explain DAEMON_REQUIRED`.

## Health

```bash
fluxctl doctor                 # whole setup, in plain words
fluxctl healthz
fluxctl readyz
fluxctl explain DAEMON_REQUIRED
```

With everything up except container support, `doctor` summarised it as `1 thing is broken.`, followed by green and red
lines, among them `FluxVM service: FluxVM is installed and running.`

## Logs, events, audit

```bash
fluxctl logs tut-web --lines 50                       # the guest's serial console
fluxctl -o table events --limit 10
fluxctl -o table events --vm tut-web --since 2h
fluxctl events --source vm --follow                   # Ctrl-C to stop (--follow not run while writing this)
fluxctl -o table audit ls --since 1h
fluxctl -o table audit ls --result failed --limit 8
```

```console
TIME (UTC)           ACTION        TARGET                                WHO              RESULT  NOTE
2026-12-05 20:44:47  pool.claim    tut-pool                              anonymous-admin  failed
2026-12-05 20:42:39  delete        keepme                                you              failed  VM keepme is protected from deletion (fl
2026-12-05 20:41:41  create        fc.json                               you              failed  spawning firecracker: No such file or di
```

CLI actions are recorded under your user name; API actions under the token name (`anonymous-admin` when auth is off).
`audit ls` also filters by `--action`, `--target`, `--actor` and `--until`; `audit export` writes the log out.

`events` merges several sources (VM, audit, backup and others). In a local read, without the daemon, Kubernetes events are
left out and the command says so.

```console
$ fluxctl alerts
Nothing in the logs needs attention (last 24h).
```

## Resource use

```bash
fluxctl top --once
fluxctl stats tut-web
fluxctl df
fluxctl usage
fluxctl find web
fluxctl quota
```

`top --once` prints a line like `1 VMs, 1 running; host memory ... MiB free of ... MiB` and a table with NAME, STATUS,
VCPU, CPU%, MEMORY, DISK I/O and NET. **Per-VM columns show `-` and `stats` reports
`has no cgroup (not running, or cgroup setup failed at launch)` when VMs were started without root**, because their cgroup
could not be created.

`df` totals VMs, branches and images and says what is reclaimable. `usage` fills in after VMs have run for a few minutes
(VM, run hours, CPU hours, memory GiB-hours, disk and network). Costs appear once you set rates, for example
`fluxctl config set usage.cpu_hour 0.04` (**not run while writing this**).

`find` searches names, labels, images and ports, and prints the command that opens each hit:

```console
machine  tut-web  running · qemu
  open: fluxctl get tut-web
```

## Network flows

```bash
fluxctl netobs summary           # flows active: 0 ...
fluxctl hubble observe           # (no flows)
fluxctl hubble endpoints         # []
fluxctl observe                  # identities, groups, policies and VMs as JSON
```

Flows come from the eBPF dataplane, which was not attached on the unprivileged test host, so everything is empty. Deeper
tools fail for the same reason:

```console
$ fluxctl diagnose tut-web
... FluxVM eBPF map is not pinned at /sys/fs/bpf/fluxvm/vms/<id>/maps/fluxvm_flows
$ fluxctl trace tut-web
... required pinned map missing: /sys/fs/bpf/fluxvm/intelligence/maps/flight_events
```

**Flow data, packet capture (`netobs capture`), `diagnose` and `trace` with a live dataplane were not run while writing
this.** See [netobs](../../netobs.md), [Hubble-lite](../../hubble-lite.md) and
[flight recorder](../../flight-recorder.md).

## Prometheus

Scrape `GET /metrics`, with a bearer token when auth is on:

```bash
curl -s -H "Authorization: Bearer $FLUXVM_TOKEN" http://127.0.0.1:47788/metrics | head
```

## What can go wrong

| You see | Fix |
|---|---|
| `DAEMON_REQUIRED` | start `fluxctl serve`, check the address and token |
| empty flows | the VM uses user NAT, or the dataplane is not attached |
| `-` in `top` | no cgroup: run the daemon with the rights to create one (for example the systemd unit) |

Next: [fleet and cluster](12-fleet-and-cluster.md).
