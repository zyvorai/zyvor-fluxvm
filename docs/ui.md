# FluxVM Studio (web UI)

FluxVM ships a web UI in the binary. It needs no install, no Node at runtime and no second port.

| Where | URL | Signs in with |
|---|---|---|
| Node daemon (`fluxctl serve`) | `http://127.0.0.1:7788/console/` | a username and password from `[[auth.users]]` / `fluxctl user add` (the sign-in page), or an API token from `[[auth.tokens]]`; nothing is asked for when neither is configured and the daemon listens on loopback |
| Fleet central (`fluxvm-agent central`) | `https://<central>/console/` | the operator token, a tenant token or key, or SSO |
| A Kairon node | `https://<node>:<console-port>/studio/console/` | the relay token (see Kairon's `docs/guides/fluxvm-studio.md`) |

How to reach it from another machine, how to sign in, tokens, and what to do when it does not work, on Linux and macOS:
[studio-access.md](studio-access.md).

`fluxctl dashboard` prints (and, on a Mac, opens) the node URL. On Linux it opens a browser only when `DISPLAY` or `WAYLAND_DISPLAY` is set; `--no-open` only prints. The token is typed into the sign-in card; it stays in the
tab's session storage and is never put in a URL.

## What it covers

**Node:** **Home** (the first page: is the cluster OK in plain English, a live dashboard, the next best action and a copy button per fix; see
[cluster-home.md](cluster-home.md)), Overview (live events, at `#/overview`), Machines (create wizard, detail with Console, Connect (SSH commands and published ports), Display (a `vz` guest's screen
with clicks and keys, or a QEMU machine's VNC console), Guest, Network and egress policy, Storage, Protect, Migration), Kubernetes (nodes and pods with CPU and memory, workloads, events, logs, a shell, traffic), Docker (the `fluxctl docker` engine: containers with start, stop and restart, images, container logs), Sandboxes, Agent sessions, Network (virtual networks, groups, network policies, services
with apply, flows, inspect, node default egress policy, traffic), Images (catalog, templates, pools, OCI),
Volumes, Branches, Backups, Node (memory, pressure, topology, GPU passthrough on Linux, Apple host and the Mac pool on a Mac), and
Access and audit (quota, events, an API explorer).

**Fleet central:** Overview, Hosts (cordon, drain, scrub, lease), Machines (launch, power, logs, delete),
Networks, Volumes, Warm pools, Tunnels, Images (the catalog), Enrollment (join tokens, node credentials), Operations, Tenants (quota, token
rotation, and each tenant's members) or API keys and Members (a tenant's team), Billing and usage (usage, budgets, invoices when there are any), Activity (audit log, alerts,
webhooks).

A VM's sheet on central has an Overview (power, console log), a **Screen** (for a macOS guest the display, refreshed every 2 seconds,
where **Control** sends your clicks, scrolling and keys to it, and pasted text and Return, Esc, Tab and ⌘ Space buttons cover Setup
Assistant; for any other VM its graphical console over VNC, live and interactive, relayed through central and the node, see
[the VM's screen in the browser](mac-cloud-tenancy.md#a-vms-screen-in-the-browser)), **Snapshots** (take with or without memory, restore, delete, and clone a VM from a snapshot
or from a stopped VM's disk) and **Run** (a command through the guest agent, 60-second limit). Operators edit the image
catalog on the **Images** page. Leases and warm-pool fill need a Mac node; on a Linux node they are refused by design.

Press **⌘K** (Ctrl+K) from anywhere for every page and every machine. Dark is the default; the sun/moon button switches and
the choice is remembered. Motion honours `prefers-reduced-motion`.

Pages a host cannot serve are hidden, not greyed: GPU passthrough appears only on Linux, the Apple host tab only on a Mac.
Many buttons have a "Copy as fluxctl" twin so the CLI form is one click away.

## How it is built

- `ui/core`: design tokens (from Netra), components, typed API client, SSE-over-fetch, router, theme, palette.
- `ui/node`, `ui/fleet`: the two apps. React 19, TypeScript, Vite; no UI or CSS framework.
- The **built** bundles `ui/node/dist` and `ui/fleet/dist` are committed and embedded with `include_dir`, so
  `cargo build` never runs Node. CI (`.github/workflows/ui-check.yml`) typechecks, tests, rebuilds and fails if a committed
  bundle is stale. To change the UI: `cd ui && npm ci && npm run build`, commit the result.
- File names are fixed and the base is relative, with hash routing, so the UI works under any reverse-proxy prefix.
  Files are served with an ETag and `Cache-Control: no-cache`; a missing file with an extension is a real 404.

## Agent sessions and sandboxes

Studio's Agents area covers every session and sandbox route except the streams and the sandbox snapshot (a host file path, so
`fluxctl sandbox snapshot ID PATH`). Open a session and pick a tab (the address keeps it as `?tab=`).

- **Files**: browse, edit text and save, delete (type the name; folders go with everything in them). Big files are read in
  slices, with an optional SHA-256 the guest computes.
- **Workbench**: Run (a command the session's policy asks about answers 428; Studio shows the exact command and offers
  approve-and-run or deny), Git, Uploads (4 MiB chunks, resumable, with a checksum), Previews (the URL is a credential:
  shown once, listed masked), Environment (probe, ssh command, wait for the screen).
- **History**: Rewind (settings, pin, go back by typing `undo`, branch several sessions, bisect a failing test), Timeline,
  Replay (dry run first; typing `replay` to run) and Promote (a plan, then typing `promote`; conflicts need an explicit choice).
- **Access**: tokens and secret grants. Secrets and token values are shown once, never the stored hash. Revoke-all needs typing.
- **Sandboxes**: Run (with a dry run that is undone), Changes (changesets with their side effects, approve, apply, baseline),
  Files, Access grants, Runtime (the unit of a native container), and on the list the warm pool and what the host can run.

Roles: Studio has no role of its own. It learns read-only from the daemon's `admin role required` answer (or an admin-only
read), then leaves everything readable and turns off the buttons that change something, with the reason as the tooltip.
An unknown role is treated as allowed; the daemon decides. Tests: `ui/e2e/agents.cjs` (`./run.sh agents`, with the
`Bearer viewer` token for the read-only case) and `ui/node/src/pages/agentPages.dom.test.tsx`.

## The redesign: navigation, dashboard, machines (Studio on a node)

**Navigation.** The top bar menus open on click or tap (a second click closes), on the keyboard (Enter, Space, ArrowDown or
ArrowUp; arrows, Home and End move through the items and Left and Right move along the bar), and, for a mouse only, on hover with
a short delay. They close on any navigation (a link, the palette or Back), a press outside, Escape (focus returns to the
button) and when focus leaves. Buttons carry `aria-haspopup="menu"`, `aria-expanded` and `aria-controls`; at 360 px the bar
collapses to a menu button. The Platform menu is grouped (Network, Run, Storage and images, Observe, Govern). A breadcrumb
shows where you are, and a connection pill shows whether the daemon answers (Connected, Reconnecting, Token needed) and its
version. Press **?** for the keyboard shortcuts: `/` search, `t` theme, `g` then `h`, `m`, `n`, `e`, `a`, `k` to go to a page.
The command palette (Cmd/Ctrl-K) also lists actions with `>`; Cmd/Ctrl-Enter copies the selected command.

**Home** is a dashboard above the existing cards: the **next best action** (how serious, why it matters, the exact command and a
copy button), rings for CPU, memory, disk and VM capacity ("room for N more"), a fleet strip (running, stopped, paused,
failed), memory and CPU charts, and recent events. Every figure is read from the daemon; where the daemon has no figure the
card says what is missing and how to get it, never a made-up number.

**Machines** is a table or a card grid (the choice is remembered), with a state chip, backend, size, address and ports, CPU,
memory and network lines, quick actions (stop, restart and delete ask first) and a **detail drawer** (`#/machines?vm=ID`, so it
can be linked): Overview (specs, disks, network interface, labels), Metrics, Network (how it is connected, forwarded ports, the
ssh command, outbound policy and traffic), Logs and Events. "Console and more" opens the full machine page.

A running machine with no IP is explained, not left as a dash: with user-mode (NAT) networking the guest has a private address
the host cannot see, so Studio shows the forwarded ports (and the ssh command for a forwarded port 22); a bridged guest that
has not reported an address, a macvtap guest, a Mac NAT guest and a machine with no network card each have their own
sentence. FluxVM records when a machine was created, not when it last booted, so the table shows the age, not an uptime.

**Network** opens with a flow diagram: machines, the node's outbound policy and the internet, with the datapath's counters on
the arrows. Hover or focus the `i` marks for what egress policy and datapath mean.

### Where the live numbers come from

| Figure | Source | History |
|---|---|---|
| Host memory, per-machine CPU and memory | `GET /v1/stats` every 5 s, plus `GET /v1/host/history` once | the daemon's ring (last hour, in memory, lost on restart); the charts show up to 15 minutes |
| Host CPU, network and disk rates | `GET /v1/stats` (cumulative counters; a rate needs two samples) | only since the page was opened, and labelled so |
| Capacity, backups, next action | `GET /v1/cluster/health` every 10 s | none |
| Events | `GET /v1/events` every 10 s | the daemon's feed |

All of it goes through one shared poller per source (`ui/core/src/poller.ts`): it pauses while the tab is hidden, backs off
(up to 60 s) when the daemon fails, and runs only while a component reads it. `usePoll` pauses and backs off the same way. An
older daemon without `/v1/stats` gets an explanation and `fluxctl top`, not an empty chart. The charts are hand-rolled inline
SVG (no chart library, no external request, nothing that the strict CSP would block). Each has a text alternative, shows values
on hover and on keyboard focus (arrow keys, Home and End), and a "Show as table" fallback.

### Look and feel

`ui/core/src/redesign.css` adds the spacing, elevation and 150 to 250 ms motion tokens, corrects text colours to WCAG AA in both
themes (`ui/e2e/shots.cjs` prints a contrast audit), and keeps the dark look with translucent cards. Dark or light follows
`prefers-color-scheme` until you choose, and `prefers-reduced-motion` turns animation off. Skeletons stand in for spinners and
are sized like what replaces them, so nothing shifts.

### Previewing with data (fixture)

`node ui/dev/fixture/server.mjs [--port 7799] [--scenario fleet|empty|one|old]` serves the built bundle with the daemon's CSP and
**invented** data: 8 machines in different states and an hour of synthetic host history (`fleet`), a daemon with nothing yet
(`empty`), one machine and no history (`one`), or an older daemon without `/v1/stats` (`old`). Every page carries a yellow
"FIXTURE DATA" strip. It is for looking at the UI, not a model of a host. `ui/e2e/shots.cjs BASE OUT_DIR` takes screenshots
(dark, light, 360 px) of Home, Machines, the drawer, Network, the open menu, the palette and the shortcuts. `ui/e2e/run.sh nav`
(`npm run e2e:nav`) checks the menus in Chrome: click, hover, keyboard, Escape, navigation and the 360 px menu.

### Setup guide (Platform, Setup guide; Home card "Finish setting up")

`#/setup` is the first-run wizard. It is read-only and has no form field: it never asks for or shows a password or a token. Four
steps, each with a Done / To do / Optional badge: **Is this machine ready** (the readiness card of Node details, `GET /v1/host/details`),
**What was found** (`GET /v1/environment`), **Sign-in** (`GET /v1/auth/session`: `setup_required` means the users file is named but
empty), and **How to reach Studio** (`GET /v1/setup/status`: listen address, loopback, TLS, trusted proxy). Each missing step shows the
exact command to copy: `fluxctl user add admin --role admin` (the password is typed at a hidden prompt on the host; with
`sudo fluxctl --config /etc/fluxvm.toml` on Linux), the restart for the platform (`sudo systemctl restart fluxvm`, or
`launchctl kickstart -k gui/$(id -u)/dev.zyvor.fluxvm` or `brew services restart zyvorai/tap/fluxvm` on a Mac, both shown, with `launchctl list | grep -i fluxvm` to tell which), the ssh tunnel for a laptop and `fluxctl studio publish` (plan, then
`--apply`) for HTTPS. An older daemon without `/v1/setup/status` still gets the tunnel and a note. Home shows a short card linking
here until the host is ready and sign-in is on; the X hides it in this browser. See [studio-access.md](studio-access.md).

### Self-test (Platform, Govern, Self-test; palette: "Run the Studio self-test")

`#/studio-test` checks that Studio works against the daemon it is talking to. **Run self-test** sends read-only requests for
the routes Studio uses (the manifest `PROBES` in `ui/node/src/lib/studioTest.ts`; the coverage test checks each is a real GET
route that the UI calls). Areas run side by side (two at a time), each area one request at a time, and **Stop** halts it. For
each route it shows pass, warn, fail or skipped with the time, and, for a fail, the exact field that is wrong ("expected
`headline` to be string, got number"). It also runs the page's own pure adapter on the reply, so "the API changed and the page
would break" is a fail. A skipped row says why: the token's role may not read it (403), or there is no machine yet to read a
detail of. An older daemon's missing route (404) is a warning. **Copy report** and **Download JSON** give the same report with
tokens, cookies and `Authorization` values redacted.

Studio also runs this once, quietly and read-only, the first time it sees a new daemon version, and shows a toast only if
something fails.

The **write phase** is off by default and shown only to an admin token (found by one harmless admin-only check). It shows its
plan, needs a tick box, creates one machine named `nc-selftest-<random>` from the first catalog image, stops, starts, pauses,
resumes, restarts and snapshots it where the backend allows, and then **always deletes it** (also after a failure and after
**Abort**). The delete helper refuses any name that does not start with `nc-selftest-`, and **Clean up leftovers** deletes only
listed `nc-selftest-*` machines. It does not run in CI because it needs a daemon that creates machines.

Headless: `npm run e2e:selftest` (`ui/e2e/selftest.cjs`) opens Studio against the mock API in Chrome, presses Run self-test, and
fails on a failed probe or console error; a second run serves a wrong-shaped reply and expects a fail that names the field. There
is no `fluxctl studio selftest`: the repo has no subcommand of that kind to follow.

### Catalog: sizes, device defaults, image build, stack templates

The routes that name things a machine is made from are wired as follows (the full list is `docs/studio-coverage.md`).

| Where | What it does | Routes |
|---|---|---|
| Platform, **Sizes and defaults** (`#/instance-types`) | Two tabs. **Machine sizes**: built-in and stored size classes (every version), Details, New version (pre-filled), Delete. **Device defaults**: disk bus, NIC model, Secure Boot, TPM, firmware; Details, Edit (overwrites), Delete | `GET/POST /v1/instancetypes`, `GET/DELETE /v1/instancetypes/{name}`, `GET/POST /v1/preferences`, `GET/DELETE /v1/preferences/{name}` |
| Images, Catalog, **Build image** | Form, then a review of the exact JSON and of the commands that run as root inside the image, then a blocking build with the result and an Add to catalog step. Windows customisation and copy-in stay in `fluxctl build-image` | `POST /v1/images/build` (then `POST /v1/images/catalog`) |
| Images, Catalog, Rename / Export | Rename needs an unlocked entry; Export writes a file on the node | `POST /v1/images/catalog/{name}/rename`, `.../export` |
| Platform, Templates | Read the file, confirm, then start; the result sheet shows what `fluxctl templates run` reported, and a refusal (no Docker engine, no cluster) is shown in the daemon's words | `GET /v1/stack-templates/{name}`, `POST /v1/stack-templates/{name}/run` |
| Home, Self-test | Shows the report the daemon kept from its last run, with its age, before anyone presses Run | `GET /v1/self-test` |
| Alerts, Usage, Home support bundle | Already built; now counted because the UI calls the routes by their literal path | `POST /v1/alerts/(un)snooze`, `GET /v1/usage`, `POST /v1/support-bundle`, `GET /v1/support-bundle/preview` |

Rules these pages follow. The form checks what the daemon would refuse (`fluxvm_core::instancetype`) before sending and still shows
the daemon's own text when it refuses; nothing is invented. Deleting a size or device defaults asks for the name to be typed because
it removes every stored version at once; machines already created keep the numbers they were made with. Built-ins are shown with a
"built in" pill and their delete button is disabled with the reason. **Role awareness**: `lib/role.ts` reads the role of a cookie
session, or asks a bearer token with `POST /v1/egress/check` (admin only, changes nothing); on a read-only sign-in every changing
button is disabled with "This sign-in is read-only" in its tooltip and under the buttons, and an unknown role leaves them enabled so
the daemon decides. The self-test manifest gains read-only probes for `/v1/instancetypes`, `/v1/preferences`, `/v1/stack-templates` and `/v1/usage`.

`/v1/migration/receivers` (target-side receivers for QEMU live migration) is **CLI-only** on purpose: there is no list route, so a page
could not show the receivers it created after a reload, and the activation token is a one-time secret that must travel to the source
host. Use `fluxctl migrate receiver`. Test: `ui/e2e/run.sh catalog` (mock: `ui/e2e/mock-catalog.mjs`) and the jsdom tests in
`ui/node/src/pages/catalog.dom.test.tsx`.

### Detected on this host and Host details

Studio used to know only what FluxVM made. The Kubernetes, Docker and Home pages now show **Detected on this host**
(`GET /v1/environment`): a Kubeza/k3s, RKE2, k0s, MicroK8s or kubeadm cluster, and Docker, Podman, containerd or CRI-O (on a
Mac: Docker Desktop, Colima, OrbStack, Rancher Desktop, Lima, UTM, QEMU, and the docker and kubectl clients), each with
version, state and how it was found, always labelled read-only and "not managed by FluxVM". The empty states of the Kubernetes
and Docker pages say what exists and what to run (`fluxctl kube up`, `fluxctl docker up`). The Host page opens with
**Host details** (`GET /v1/host/details`): the verdict "Ready to run VMs?" with exact reasons, and grouped cards for the
machine, processor, memory, storage, virtualization (Linux: KVM, IOMMU/VFIO, PCI; Mac: chip, Hypervisor.framework,
Virtualization.framework, Rosetta), network and the tools FluxVM uses, with inline bars, a plain sentence under each card and
**Copy as text** for support. An older daemon (no route) shows "This daemon is older than Studio ... Upgrade". Code:
`node/src/pages/Detected.tsx`, `HostDetails.tsx`, `lib/environment.ts`. The mock (`e2e/mock-detect.mjs`) serves the JSON that Rust
tests write to `ui/dev/fixture/*.json` (`UPDATE_GOLDEN=1 cargo test -p fluxvm-core golden; UPDATE_GOLDEN=1 cargo test -p
fluxvm-api environment_golden`), so a shape change in Rust fails the UI suites. `./run.sh detect` checks 360/390/414/1280 px, light and dark.

### Route coverage

`docs/studio-coverage.md` lists every REST route the daemon registers and whether Studio uses it. It is generated
(`node ui/dev/routes.mjs --write`) from the router code; a route counts as wired only when the UI source calls it (an `api.*`
or `fetch` call, or a path built in `node/src/lib`). `ui/node/src/coverage.test.ts` fails on an unclassified route or a stale file.

### Platform, Network and Host (hardware, traffic, clusters)

These pages change the host or the cluster, so every change follows the same rules: the thing's own name is typed again before the
action turns on (`TypedConfirm`), a preview comes first where the daemon has one, a refusal from the daemon is shown in its own words,
and a read-only session sees the control disabled with the reason. The role comes from `GET /v1/auth/session` (cookie sessions); a bearer
token has no role Studio can read, so its controls stay on and the daemon decides (`ui/node/src/lib/role.ts`).

- **Node** (`#/host`, tabs): Overview; *GPUs and devices* (bind and release with the preflight as the preview and the device address
  typed; mediated devices create and remove, a device a machine holds cannot be removed); *Storage* (`/v1/host/storage`: the volume
  and every machine, branch and the image cache by space); *Apple host* (macOS only: host overview, the capability table with the
  reason a feature is missing, the macOS restore image with a typed download). `#/host?tab=storage` is in the nav as *Disk use*.
- **Network** (`#/network`, tabs): *Observe* (live flows with validated filters, roll-up history and heaviest peers, the datapath's
  Hubble-style flows, the datapath summary) and *Capture* (bounded packet capture: starting needs the machine's name typed, a capture
  without a host, port or protocol is explained before it is sent, stopping discards the packets and needs the name typed). *Details*
  on a virtual network, security group and Cilium policy; remote identities in the IP cache (add, remove with the number typed);
  *Refresh DNS names*; the nftables redirect snippet (read only, Studio never applies it). `#/network?tab=observe` is in the nav as
  *Live traffic*. Downloading a `.pcap` stays in the terminal (`fluxctl netobs capture download`).
- **Kubernetes** (`#/kubernetes`, *Upgrade and backups*, also `?view=operations`): the same Cluster operations card as Home (preview
  of the upgrade plan, cluster name typed, progress, plain-English failures), the cluster's backups with a schedule form that holds to
  the daemon's limits, and *Recent operations* (`GET /v1/k3s-ops`; the daemon forgets finished ones when it restarts).
- **Mac** (`#/mac`, *Disk*): what images, instances and volumes use and what a prune would free. Read only: the prune command is
  offered to copy.

Left in the terminal on purpose (`docs/studio-coverage.md` has the reason): binding an arbitrary PCI function, and the hibernation
check that needs a manifest file. Both are `not-in-ui`.

The mock behind `npm run e2e:platform` is `ui/e2e/mock-platform.mjs` (invented data, including the daemon's refusals). It is not a
model of a real host: nothing here was run against a real daemon, a GPU, an IOMMU or a Mac.

### Machine tools (the Machine drawer)

Click a machine (or use the command palette and type "Guest tools web-01") to open its drawer. Beyond Overview, Metrics, Network, Logs
and Events it has tabs for the per-machine admin tools, linkable as `#/machines?vm=ID&tab=NAME`:

| Tab | What is in it |
| --- | --- |
| Resources | CPU and memory hotplug, balloon, resource limits, disk throttles, NUMA and pressure, memory report, eject CD-ROM |
| Guest tools | What the guest agent reports, run a command, firewall rule, password reset, time sync, file-system freeze, SSH keys |
| Snapshots and backups | Checkpoints, restore a backup, branches of this machine, fork (with a dry-run plan), CBT backup and restore with a progress bar |
| Power and lifecycle | Kill, hibernate and discard hibernation state, freeze and thaw, start from a checkpoint, rename and labels, save as template |
| Security and access | Attestation, guard, Mac sign-in, user-mode network policy, USB, Mac attestation |
| Advanced | Incident bundle (collect, download, delete), live-migration tune and finish, operations log |

The Machines page also has Import hibernated; the Images, Volumes and Branches pages gained detail sheets, sandbox template build,
and branch export and import. The tools follow these rules: every change is off for a read-only role with the reason shown (the role
comes from the cookie session, otherwise from the harmless admin-only `POST /v1/egress/check`); irreversible actions ask for the
machine's name; forms show the daemon's own error text; the S3 secret key and the encryption key of a CBT backup are never stored or
shown again; the guest memory dump stays on the host. CBT has no "list backups" route, so the tab keeps a log in this browser of the
manifest keys it has made. Routes that are not forms are classified in `ui/dev/coverage-rules.json` with a reason (WebSocket tunnels and
serial ports, the whole-disk download of a backup, and the sandbox snapshot delete, which stays `not-yet-wired`).

### Security model

- The files are served without auth for GET/HEAD; they hold no data. Every API call carries the bearer, or the session cookie
  plus its CSRF token (see below).
- Strict CSP: `script-src 'self'` (no inline script; the theme bootstrap is an external file), `connect-src 'self'`,
  `frame-ancestors 'none'`. Same-origin only, so there is no CORS.
- Browsers cannot send `Authorization` on a WebSocket. `POST /v1/vms/{id}/ws-ticket` (token required) mints a single-use,
  30-second ticket bound to a VM and a kind (console or serial); `GET /console/ws/{ticket}` redeems it. Agent-session
  terminals use the existing `pty-ticket`.
- Central refuses changes made with an SSO cookie unless the request carries `X-FluxVM-Console`; Studio sends it.


- **VNC console (QEMU machines).** QEMU already listens on `vnc.sock` in each machine's workspace. `POST /v1/vms/{id}/ws-ticket`
  with `{"kind":"vnc"}` (admin) mints a ticket, refused up front with the reason when the machine is not QEMU, not running or has
  no socket; redeeming it at `GET /console/ws/{ticket}` bridges a WebSocket to that socket, raw RFB bytes in binary frames. The
  Display tab runs [noVNC](https://github.com/novnc/noVNC) 1.7.0 (loaded on first use, a separate `assets/rfb.js` chunk) over it.
  The socket takes no password, so the ticket, which only an admin can mint, is the whole access control. noVNC is licensed
  MPL-2.0; see `NOTICE`.

### Signing in with a username and password

`fluxctl user add alice --role admin` (the password is typed at a hidden prompt, or piped on stdin; never an argument or an
environment variable) lets alice sign in at `/console/login.html`. Studio sends a signed-out visitor there when the daemon has
users; the token card stays reachable at `/console/#/token` ("Use an API token instead"). Exposing it to other people: read
[public-access.md](public-access.md) first. **Publishing Studio is one command**, `sudo fluxctl studio publish --mode gateway|proxy
--host NAME --apply` (plan first without `--apply`; `fluxctl studio status` checks it; `fluxctl studio unpublish` undoes it): it sets
up sign-in, TLS, the gateway or proxy, the firewall and a service token for machine clients such as Kairon, and leaves the first
admin password to you at a hidden prompt.

The page is plain HTML, CSS and one script (`ui/node/public/login.{html,css,js}`, copied into the embedded build): username
first with a round arrow, then the password slides in and takes focus (the second step always appears, so the page never
says whether a user exists), a Back link, show/hide password, a Caps Lock note, Enter submits, a spinner in the button while
the request runs (a second submit is ignored), a plain "Incorrect username or password", and "Too many attempts. Try again in
4:32" with a countdown. System fonts only, no web fonts, no CDN and no external request; works under the strict CSP (no inline
script or style). Light and dark follow Studio's theme setting (else the system's); `prefers-reduced-motion`,
`prefers-contrast` and forced colours are honoured; inputs are 17 px (no iOS zoom), labelled, with `autocomplete="username"` and
`"current-password"` so password managers and autofill work; it fits 320 px. If password login is off because the daemon would
serve passwords over plain HTTP beyond loopback, the page says so in plain words and shows no form.

What the console does with a cookie session: it reads `GET /v1/auth/session` once for the CSRF token and sends it as
`X-CSRF-Token` on every changing request; sign out calls `POST /v1/auth/logout` and returns to the sign-in page. A bearer token,
when one is stored in the tab, is used instead and needs no CSRF token.

`ui/node/src/login.dom.test.ts` (jsdom, part of `npm test`) covers the flow, the lockout countdown, double submit, the
accessibility attributes and the no-external-request rule. `ui/e2e/login-shots.cjs` drives the real page in Chrome against a
daemon that has a user and saves screenshots (username, password, error, lockout, light, dark, 320 px).

#### First sign-in

There is no default user or password. The first account is made on the host: `fluxctl user add <name> --role admin` (a hidden
prompt asks for the password). The sign-in page has a collapsed **Need an account?** under the form (both commands with copy
buttons; the same text whether or not any user exists; it never lists users), and when password login is set up but the users file
is still empty the page shows a **Set up FluxVM Studio** panel with the first-admin command instead of the form. A forgotten
password is reset with `fluxctl user passwd <name>` on the host (restart the daemon once after the very first user, so it
knows sign-in is on; `fluxctl user add` prints the exact restart command for your platform); recovering when every admin is locked out, and what an operator
without host access can and cannot do, is in [public-access.md](public-access.md#first-sign-in). The session endpoint reports
`setup_required` for the empty case.

### Development

    cd ui && npm ci
    FLUXVM_DEV_API=http://127.0.0.1:7788 npm run dev          # node UI on :5174, proxies /v1
    npm run dev:fleet                                          # fleet UI on :5175, proxies /fleet and /auth
    npm run typecheck && npm test && npm run build

The previous consoles (`/console/legacy` on the node and on central) were removed in 0.4.14; Studio replaces them.

### Page smoke test

`ui/e2e/run.sh node|fleet` (or `npm run e2e` in `ui/`) starts a mock API, drives every page in Chrome through
playwright-core at 390 px and 1280 px in both themes, and fails on console errors, failed requests, horizontal
overflow, controls with no accessible name and pages without exactly one `<h1>`. It covers 18 node routes and 13 fleet routes. `ui/e2e/run.sh vmtools` (`npm run e2e:vmtools`) opens a VM's sheet and the Images page in Chrome against the same mock and checks the calls the page makes: the pixel a click lands on, merged keystrokes, snapshot, clone and command requests, and the catalog's PUT and DELETE. It is a regression net, not a substitute
for trying the UI against a real daemon.

### VM tools on a real guest

`scripts/vz-studio-live-test.sh` (Apple silicon only) starts a node daemon with the vz runner, a central and a node agent, boots the
`agent-micro` guest and drives a VM's sheet in Chrome: the screen, a snapshot (take, clone, restore, delete) and a command, each
confirmed on the node's API. Control (clicks and keys) is only offered for macOS guests, so it is covered by the mock-API test
(`ui/e2e/run.sh vmtools`) and the node's `scripts/vz-input-live-test.sh`, not by this one.

### Fleet form flows

`ui/e2e/flows.sh` (or `npm run e2e:flows` in `ui/`) is the real-daemon counterpart for the fleet app's forms. It starts a
`fluxvm-agent central` and one simulated Mac (`BIN`, default `target/debug/fluxvm-agent`; rebuild it after changing the UI,
because the build is embedded), then drives the join-token sheet (validation, create, revoke), the lease sheet (the 24-hour
minimum, a tenant is required, the lease appears with its countdown) and the billing page in Chrome. Every flow is confirmed
through the API afterwards, so a toast alone cannot pass it. To use a central that is already running, set `FLOWS_URL` and
`FLOWS_TOKEN`. The run force-releases its lease and scrubs the Mac, so it can be repeated against the same central.

### Fleet sign-in and pages by role

`scripts/e2e/console-ui.sh` (also `scripts/test-release-e2e.sh --suite console-ui`) starts a `fluxvm-agent central`, two simulated
Macs and a tenant with a lease and a VM (`BIN`, default `target/release/fluxvm-agent`). In a headless browser it signs in with a
wrong token, then as the operator and as the tenant, checks that the nav offers that role's pages, opens each one through its menu
and again at 390 px, opens a host's drain sheet and the VM's sheet, and signs out. It fails on script errors, console errors,
failed requests and HTTP errors that signing in does not explain. Set `PW_CHROME` to use a browser other than the installed Chrome.
