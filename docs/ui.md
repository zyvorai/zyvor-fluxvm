# FluxVM Studio (web UI)

FluxVM ships a web UI in the binary. It needs no install, no Node at runtime and no second port.

| Where | URL | Signs in with |
|---|---|---|
| Node daemon (`fluxctl serve`) | `http://127.0.0.1:7788/console/` | a username and password from `[[auth.users]]` / `fluxctl user add` (the sign-in page), or an API token from `[[auth.tokens]]`; nothing is asked for when neither is configured and the daemon listens on loopback |
| Fleet central (`fluxvm-agent central`) | `https://<central>/console/` | the operator token, a tenant token or key, or SSO |
| A Kairon node | `https://<node>:<console-port>/studio/console/` | the relay token (see Kairon's `docs/guides/fluxvm-studio.md`) |

`fluxctl dashboard` prints (and, on a Mac, opens) the node URL. The token is typed into the sign-in card; it stays in the
tab's session storage and is never put in a URL.

## What it covers

**Node:** **Home** (the first page: is the cluster OK in plain English, the next best action and a copy button per fix; see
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
[public-access.md](public-access.md) first.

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
password is reset with `fluxctl user passwd <name>` on the host; recovering when every admin is locked out, and what an operator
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
