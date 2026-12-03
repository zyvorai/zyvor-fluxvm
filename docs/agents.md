# Background services: `fluxctl agents`

Every FluxVM LaunchAgent on this Mac in one place: the daemon, the Kubernetes and Docker agents, per-worker keepers, the fleet node
agent, and the vmnet and USB helpers. Studio shows the same list on Home, "Background services" (`GET /v1/agents`).

```sh
fluxctl agents                       # list, worst first; exit 1 when anything needs attention
fluxctl agents show kube             # one agent in full: health, advice, program, restarts, plist, log and its last lines
fluxctl agents logs kube -n 100 -f   # the end of its log, then whatever is appended (Ctrl-C stops)
fluxctl agents restart kube          # kickstart a loaded agent; load one that is installed but not loaded
fluxctl agents stop kube             # unload it, keep the plist (comes back at the next login or on `restart`)
fluxctl agents repair [--dry-run]    # load every installed agent that is not loaded
fluxctl agents repoint node          # point a STALE agent at a program that exists (says what it would do)
fluxctl agents repoint node --yes    # do it: keeps <plist>.bak, then loads it again
```

A name is a label or a short name: `daemon`, `kube`, `docker`, `node-agent`, `vmnet`, `usb`, or the part after `dev.zyvor.fluxvm-`
(for example `central`, `gha`, `node`).

## Health

| Health | Meaning | What to do |
|---|---|---|
| OK | Loaded, and running or idle with a clean last exit | nothing |
| NOT LOADED | Installed, but launchd does not have it | `agents repair` |
| FAILING | Loaded, not running, last exit was an error | `agents show NAME` and read the log; `agents restart NAME` |
| STALE | The program in the plist no longer exists | `agents repoint NAME`, or the agent's own `install` command |

The list also says how many times launchd has started an agent ("started 40 times"): a large number with no process is a crash loop,
which "loaded" alone does not show.

## What can change your files

Nothing here deletes a plist or uses `sudo`. `restart`, `stop` and `repair` only talk to launchd. `repoint` is the one command that
writes a plist, and only with `--yes`: it replaces the first `ProgramArguments` string, keeps every other argument, saves the old
file as `<plist>.bak`, and loads the agent again.

`repoint` writes `<plist>.bak` with mode 0600 and never through a symlink (an old or planted `.bak` is replaced, not followed), and the new plist replaces the old one by rename, so a crash cannot leave it truncated. It refuses a plist whose `ProgramArguments` is not a non-empty array. If loading the agent again fails, the message says the agent is now unloaded and where the old plist is; fix the cause and run `agents repair`.

`repoint` guesses the new program only for `fluxctl` and `fluxvm-agent`, taking the one next to the `fluxctl` you ran. For a script or
anything else it stops and asks for `--program PATH`.

## Studio and the API

Home, "Background services" has Repair, and per row a Restart and a Log button (the last 40 lines). They call:

| Route | Does |
|---|---|
| `GET /v1/agents` | the list, as `fluxctl agents` |
| `POST /v1/agents/repair` (`?dry_run=true` only says which) | load every installed agent that is not loaded |
| `POST /v1/agents/{label}/restart` | restart one |
| `GET /v1/agents/{label}/log?lines=N` | the end of its log |

`repair`, `restart` and `log` change or reveal host state, so they need an **admin** token: a read-only token gets 403 (`admin role required`). The list is readable with any token. Nothing over HTTP edits a plist; `repoint` is CLI only.

## Tested

The decisions are unit-tested with a fake `launchctl` (`crates/fluxvm-core/src/launch_agents.rs`). `scripts/agents-live-test.sh`
drives every command on a real Mac: read-only by default, and with `--install --yes` one full install, list, restart, logs and
uninstall cycle for the node agent, then stop, restart, a stale plist and `repoint` (dry run and `--yes`, with the `.bak`). Last run: 41 checks passed on an Apple M6, macOS 27.3, 2026-12-02. `repoint` has not been run on the three real stale agents (`central`, `gha`, `node`).
