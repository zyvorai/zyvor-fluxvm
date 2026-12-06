# 14 FluxVM Studio (web UI)

**Goal:** open the web UI and know where things are.

> **The pages were not clicked through while writing this.** The daemon's `/console/` URL and the central one both
> answered `200`; the page list below comes from the UI's source (`ui/node/src/nav.ts`) and [the UI guide](../../ui.md).

## Open it

Studio is built into the binaries; there is nothing else to install.

```bash
fluxctl serve                    # if not already running
fluxctl dashboard                # opens the browser
fluxctl dashboard --no-open      # just prints the URL
```

```console
http://127.0.0.1:7788/console/
```

With no `[[auth.tokens]]` configured and the daemon on loopback, there is no sign-in. Once tokens exist, paste one into
the sign-in card; it stays in the tab's session storage.

## Where things are

| Group | Pages |
|---|---|
| Home | Home (is everything OK, with a fix per problem), Overview (counts, live events), Alerts |
| Machines | Machines (create wizard; per-VM console, connect, display, guest, network, storage, protect), Branches |
| Agents | Sandboxes, Agent sessions |
| Platform | Network, Kubernetes, Mac, Apps, Docker, Mac fleet, Templates, Images, Volumes, Backups, Usage, Host, Access & audit, Audit log, Events, Cheatsheet |

Press **Cmd-K** to jump to any page or machine (the CLI twin is `fluxctl find`). Many buttons offer "Copy as fluxctl".
Pages your host cannot serve are hidden.

The CLI chapters map to Studio like this: lifecycle and access (02 to 04) are under Machines; branches (06) under
Branches; sandboxes and sessions (15) under Agents; backups and volumes (11) under Backups and Volumes.

## The fleet console

`fluxvm-agent central` serves a different console at its own `/console/`: Hosts, Virtual machines, Networks, Volumes,
Warm pools, Tenants, Billing, Activity and more. Try it with the simulated Macs from [chapter 13](13-mac-fleet.md) and
paste the operator token.

## From another computer

Keep the daemon on loopback and use an SSH tunnel: `ssh -L 7788:127.0.0.1:7788 you@mac.local`. If you listen on the
network instead, configure tokens and TLS first ([auth](../../auth-oidc-mtls.md)). **Not run while writing this.**

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| Page does not load | Is the daemon up? `curl http://127.0.0.1:7788/healthz` |
| Asked for a token you did not set | Some config file defines `[[auth.tokens]]`; `fluxctl config path` shows which file |
| Old UI after rebuilding | The bundle is embedded at build time; rebuild `fluxctl` and restart the daemon |

Next: [15 AI agents](15-ai-agents.md)
