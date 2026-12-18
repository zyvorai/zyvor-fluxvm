# Studio guide

A page-by-page tour of FluxVM Studio, the web UI the daemon serves at `/console/`. It is written from the Studio source
(`ui/node/src/nav.ts` and the pages) and lists only what is there. It does not describe how the pages look; the screens
change faster than this text. For getting in and signing in, read [Studio access](studio-access.md); for the API routes each
page calls, [Studio coverage](studio-coverage.md); for a shorter reference, [ui.md](ui.md).

Studio signs in with a password (a user from `fluxctl user add`) or an API token. Password sign-in, "Your sessions" and the
setup guide need **FluxVM 0.4.36 or newer (not yet released; on main)**; on the published 0.4.35 use a token or, on a loopback daemon with
no token configured, no sign-in at all. A signed-in **read-only** user sees the same pages with the changing buttons disabled and
a reason on hover; the daemon enforces it either way.

## Moving around

- The top bar has one menu per group: **Home**, **Machines**, **Agents**, **Platform**. Platform's menu has the sections
  Network, Run, Storage and images, Observe and Govern.
- **Command palette:** press `Cmd+K` (macOS) or `Ctrl+K`. It searches machines, pages and groups, copies commands, shows the
  keyboard shortcuts and toggles the theme.
- **Theme toggle:** the light/dark switch in the top bar, and "Toggle light / dark theme" in the palette.
- **Connection pill:** shows whether Studio can reach the daemon.
- **"FluxVM is restarting, retrying...":** shown on the sign-in page and on an open page while the daemon is briefly
  unreachable, for example during `systemctl restart fluxvm`. Studio reconnects by itself; you do not need to reload
  (this banner is in 0.4.36 or newer; not yet released; on main).
- **"This daemon is older than Studio":** a page asked for a route the daemon does not have. Upgrade the daemon; the rest of the page works.

## Home

`/console/#/` answers "is everything OK" in plain words.

- **Headline** and a one-line **capacity** summary.
- **Five summary tiles:** Machines, Memory, Disk, Backups, Alerts. Each links to its page. The numbers count up when the page
  loads; machines and memory carry a small sparkline; a tile pulses once when its colour changes. Memory and disk turn
  yellow at 80 percent and red at 92 percent; a host that reports nothing shows "-" instead of 0 percent.
- **Next best action:** one line with how serious it is (a pill), what to do, and a **Copy** button for the command.
  **Why and how** opens the reason and the exact command. "Studio shows and explains": you run the command in a terminal on
  the named machine. Items marked safe can be tried with `fluxctl fix --dry-run` first.
- **Finish setting up** card while setup is unfinished (hide it with the X). It links to the [Setup guide](#setup-guide).
- **Host at a glance:** gauges for CPU, Memory, Disk and Capacity, a **Fleet** strip (running, stopped, paused, failed),
  live memory and CPU charts, and **Recent events**. Figures come from this daemon and refresh about every 5 seconds.
  A daemon without `/v1/stats` shows a note and no CPU, network or per-machine charts.
- **Check my setup:** reads `/v1/doctor` and shows what needs attention.

## Machines

- **Machines** (`#/machines`): every VM of every backend. A **Table** and **Cards** switch (remembered in this browser), a
  search box (name, id, IP or `label=value`) and state filters (All, Running, Stopped, ...). Each row shows state, a
  short network and port summary, and live CPU, memory and network, with start, stop, restart, pause, resume and delete
  actions (delete asks for confirmation). **New machine** opens the create form; **Import hibernated...** registers a machine
  hibernated on another node. Machines in a *stack* get Start all / Stop all. Click a machine for its page (tabs include
  Console, Guest, Display and Connect where the machine supports them).
- **Branches:** saved machines you can start again.
- **Agents, Agent sandboxes:** disposable, isolated machines. **Agent sessions:** confined workspaces for agents ([agent sessions guide](agent-sessions-guide.md)).

## Alerts

`#/alerts`: what needs attention now. The list covers warnings and errors of the last day (choose **Last 24h, 7d or 30d**),
failed backups and schedules, unhealthy Mac instances and cluster health problems. Each row says what is wrong, what to do
and, where there is one, `fluxctl explain CODE`. **Snooze** hides an alert for 24 hours (it comes back if it is still wrong);
**Bring back** undoes it; the **Snoozed: hidden/shown** button toggles them. Snoozing needs the admin role. With nothing
wrong the page says **All clear**. A **Copy** button gives the equivalent `fluxctl` command.

## Backups

The **Backups** page lists standalone disk backups, newest first, and deletes one you no longer need. To make or restore a
backup of a machine, open the machine and use its **Protect** tab. A k3s cluster has its own Backups card (Back up now,
automatic backups on or off, Change schedule, **Verify**, and **Restore**, which asks you to type a confirmation); see
[kube-backups.md](kube-backups.md). The Home tile **Backups** summarises freshness.

## Platform

The Platform menu, as `nav.ts` lists it:

| Section | Pages |
|---|---|
| Network | **Network** (outbound policy, networks, groups and services; tabs include Observe), **Live traffic** (flows, history and packet capture) |
| Run | **Kubernetes** (clusters, nodes, pods), **Docker** (containers and images of the engine), **Apps** (run an image on a cluster), **Templates** (one-command stacks), **Mac**, **Mac fleet** |
| Storage and images | **Images** (catalog, templates, warm pools), **Sizes and defaults** (named machine sizes), **Volumes**, **Backups** |
| Observe | **Usage** (CPU, memory, disk, network per machine, kept 90 days), **Node** (memory, GPUs, devices, topology), **Disk use**, **Events** (everything that happened, live) |
| Govern | **Access and audit**, **Audit log**, **Setup guide**, **Self-test**, **Cheatsheet** |

Some pages (Mac, Mac fleet, Kubernetes, Docker) only have content on hosts that have those features.

## Access and audit

`#/access`, with three tabs.

- **Access:** *Your quota*, *Security features* (what this node can enforce), *Runtime*, **Your sessions** and a note on tokens.
  - **Your sessions** lists your own sign-ins: when each started, when it was last active, and which one is **This device**. **Sign out**
    ends one other session; **Sign out other devices** ends all but the current one. Only your own sessions are listed, and
    the session in use is never ended from here. It is hidden for a token sign-in (a token has no sessions). Needs 0.4.36 or newer; not yet released; on main.
  - **Tokens and roles:** tokens are issued and revoked with `fluxctl token` on the node, never in the browser.
- **Events:** recent events as a table.
- **API explorer:** every route the daemon serves (from `/v1/openapi.json`), filterable; read-only routes without parameters can be run
  in place; any route can be copied as a `curl` command.

**Audit log** (`#/audit`): who changed what, and when (every change made through `fluxctl` or the API, never secrets; reads are
not recorded). Filter, copy the matching `fluxctl` command, or Export. It needs an admin token.

## Setup guide

`#/setup` is read-only: it never asks for a password or a token. It has four steps: (1) is this machine ready to run VMs,
(2) what was found on this machine, (3) sign-in (is anyone able to sign in yet; if not, the `fluxctl user add` command), and
(4) how to reach Studio (listen address, TLS). Home links to it while setup is unfinished.

## Self-test

`#/studio-test` answers "does Studio work against this daemon?". **Run self-test** sends about 25 read-only requests (at
most two at a time), checks each answer has the fields the pages read, and shows pass, warn, fail and skipped per area with
the time it took. **Copy report** and **Download JSON** export it. An optional *Write phase* exercises changes and cleans up
after itself. The command-line twin is `fluxctl self-test [--fix] [--json]`.

## Cheatsheet

`#/cheatsheet` lists the commands you will want, ready to copy.

## When something looks wrong

[Studio access, Troubleshooting](studio-access.md#troubleshooting), then Self-test, `fluxctl doctor`, and
`fluxctl support-bundle` ([support-bundle.md](support-bundle.md)) for a file to send to a maintainer.
