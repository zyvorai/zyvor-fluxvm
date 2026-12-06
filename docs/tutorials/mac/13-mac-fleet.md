# 13 A Mac fleet

**Goal:** try the fleet control plane on one Mac with simulated nodes, then see what setting up real Macs involves.

Two tools, easy to mix up:

| Tool | What it does |
|---|---|
| `fluxvm-agent central` + `fluxctl fleet` | a central service that places VMs on registered Macs |
| `fluxctl mac-fleet` | sets up and manages several Macs over SSH |

## Try central with simulated Macs

Nothing boots. Use three terminals (or add `&`).

```bash
fluxvm-agent central --listen 127.0.0.1:7799 --state-dir ./central-state
```

Always pass `--listen`: the default is `0.0.0.0`, which exposes it to your network.

```console
No --token given: generated the operator token (shown once).
  token: fvo_<redacted>
  stored in ./central-state/operator-token (mode 0600)
  change it with --token, or delete that file to get a new one
```

```bash
export FLUXVM_AGENT_TOKEN="$(cat ./central-state/operator-token)"
fluxvm-agent sim-node --name studio-1 --central http://127.0.0.1:7799
fluxvm-agent sim-node --name mini-1 --central http://127.0.0.1:7799 --vcpus 10 --memory-gib 16 --label zone=lab
```

(While writing this, the token was passed with `--token` and central ran on another port.)

```bash
fluxctl -o table fleet --central http://127.0.0.1:7799 status
fluxctl -o table fleet --central http://127.0.0.1:7799 nodes
```

```console
Macs     2 of 2 healthy, 0 leased, 0 cordoned
vCPUs    ░░░░░░░░░░░░░░░░  0 of 22
Memory   ░░░░░░░░░░░░░░░░  0 GiB of 48 GiB
VMs      0
Tenants  0

Every Mac is reporting. Nothing needs you.

MAC       STATE      LEASE  MACOS  VMS  FREE              SEEN
mini-1    available  -      ○○     0    10 vCPUs, 16 GiB  now
studio-1  available  -      ○○     0    12 vCPUs, 32 GiB  now
```

Launch, cordon, run, and read the activity log:

```bash
F() { fluxctl -o table fleet --central http://127.0.0.1:7799 "$@"; }
F launch web-1 --disk /tmp/example.raw --guest linux --vcpus 2 --memory-gib 4 --ttl 1h
F vms
F cordon mini-1
F uncordon mini-1
F run web-1 -- uname -a
F events
```

```console
✓ Launched web-1 on mini-1 (/tmp/example.raw, 2 vCPUs, 4 GiB)
NAME   STATUS   MAC     GUEST  SIZE            AGE  ID
web-1  running  mini-1  Linux  2 vCPUs, 4 GiB  0s   6d9aa750
✓ mini-1 cordoned: no new VMs are placed on it. Running VMs are untouched.
✓ mini-1 uncordoned: it takes new VMs again.
[simulated web-1] 'uname' '-a'
WHEN  WHO       WHAT                                              RESULT
now   operator  POST /fleet/nodes/mini-1/uncordon                 done
now   operator  POST /fleet/nodes/mini-1/cordon                   done
now   operator  POST /fleet/vms web-1                             done
```

The simulated disk path does not need to exist. `fleet tenant create acme` prints a tenant token **once**. The console
is at `http://127.0.0.1:7799/console/`. Stop everything with Ctrl-C.

More: [fleet quickstart](../../fleet-quickstart.md), [`fluxctl fleet`](../../fluxctl-fleet.md),
[Mac cloud](../../mac-cloud.md), [tenancy](../../mac-cloud-tenancy.md), [enrollment](../../fleet-enroll.md). Placement
has been tested with simulated Macs and on loopback, not with a real multi-Mac fleet.

## Set up real Macs over SSH: `mac-fleet`

> **Only `--dry-run` was run while writing this.** The [quickstart](../../mac-fleet-quickstart.md) says it has not been
> run against a real Mac.

> **The default install step has nothing to download.** `mac-fleet up` installs a pinned release
> (`--release`, default: your `fluxctl` version) by fetching `fluxvm-<version>-macos-arm64.tar.gz` from GitHub. No
> published release currently has a macOS package ([01](01-install.md#what-is-actually-published)). You would need your
> own mirror in the same layout, given with `--release-base`; `--via brew` relies on the withdrawn tap. Without a mirror
> `up` stops at the download and says so.

See exactly what would be sent:

```bash
fluxctl mac-fleet up admin@mini-1.local --central https://fleet.example:7790 --token-file ~/join.token --dry-run
```

```console
# dry run: nothing was sent to any Mac. Each command below is what would run.
ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=10 ... -- admin@mini-1.local '/bin/sh -c '...
```

The token file must exist even for a dry run. An inventory file works the same way:

```yaml
# fleet.yaml
version: 0.4.21
user: admin
hosts:
  - host: mini-1.local
    labels: [zone=lab]
```

```bash
fluxctl mac-fleet apply fleet --dry-run
```

Other subcommands (`status`, `exec`, `upgrade`, `remove`, `doctor`, `run`, `drain`) are in `fluxctl mac-fleet --help`.

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| `fleet` cannot connect | Pass `--central` (or `CENTRAL_URL`) |
| 401 | Wrong or missing `FLUXVM_AGENT_TOKEN`; the operator token is in `<state-dir>/operator-token` |
| `mac-fleet` refuses a host key | Verify it, then use `--accept-new-hostkey` knowingly |
| A Mac drops out after reboot | FileVault and no automatic login: nobody is logged in |

Next: [14 Studio](14-studio.md)
