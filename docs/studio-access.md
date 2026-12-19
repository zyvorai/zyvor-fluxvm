# Reaching and signing in to Studio and the API (Linux and macOS)

This is the one page to read if you want to open FluxVM Studio, sign in, let someone else in, or reach a daemon on another
machine. It covers Linux (systemd) and macOS (launchd). The details of publishing behind TLS are in
[public-access.md](public-access.md); the Studio pages themselves are in [ui.md](ui.md).

> **Requires FluxVM 0.4.36 or newer** for `fluxctl user`, `fluxctl token`, Studio password sign-in,
> persistent sessions and "Your sessions". The published v0.4.35 has none of them (`unrecognized subcommand 'user'`). Token
> sign-in with `[[auth.tokens]]` written by hand works on older releases. [Which version has what](install.md#which-version-has-what).

**Studio controls virtual machines**: it creates and deletes them, opens shells in them and reads their disks. Anyone who can
sign in as an admin can do all of that. Treat every way of reaching it as a way into the host.

## Quick start

**New install? Open the setup guide.** Studio has a first-run page at `#/setup` (`/console/#/setup`; Home links to it while setup is
unfinished). It shows, read-only, whether this machine is ready, what was detected, whether anyone can sign in yet, the listen
address and TLS state, and the exact commands below for the steps that are left. It never asks for a password or a token: creating
a user stays a `fluxctl user add` at a hidden prompt on the host.

Pick one. All three assume the daemon is already running (`curl -s http://127.0.0.1:7788/healthz` answers `{"ok":true}`).

**1. Only me, on this machine (nothing to set up)**

```bash
fluxctl dashboard          # opens http://127.0.0.1:7788/console/ (prints it with --no-open)
```

With no token, user or OIDC configured and the daemon on `127.0.0.1`, Studio needs no sign-in. See
[Local sign-in](#local-sign-in) for what changes once you add the first login.

**2. Me, from my laptop to a server or a Mac mini (ssh tunnel, nothing published)**

```bash
ssh -N -L 7788:127.0.0.1:7788 -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 USER@HOST
# leave it running, then open  http://127.0.0.1:7788/console/  on the laptop
```

The daemon stays on loopback and no port is opened on the network. Sign in as in [Local sign-in](#local-sign-in).
Details and variants: [ssh tunnel](#a-ssh-tunnel-the-default-recommendation).

**3. Other people, with a login, over HTTPS**

```bash
# on the host that runs the daemon
fluxctl studio publish --mode proxy --host studio.example.com --allow-cidr 203.0.113.0/24      # the plan; changes nothing
sudo fluxctl studio publish --mode proxy --host studio.example.com --allow-cidr 203.0.113.0/24 --apply
```

(`--mode gateway` instead of `proxy` on a Kubernetes node.) It sets up sign-in, a TLS proxy or gateway, a firewall rule and a
service token, and asks for the first admin password at a hidden prompt. Read [publish](#c-fluxctl-studio-publish) first, and
prefer a VPN or an allow-list over an open address. On a Mac use the manual Caddy recipe, [Caddy](#d-reverse-proxy-by-hand-caddy-and-nginx).

## What runs where

| Piece | Where | Notes |
|---|---|---|
| The daemon, `fluxctl serve` | the host that runs your VMs | REST API and Studio on one port, default `listen = "127.0.0.1:7788"` |
| Studio | served by the daemon at `/console/` | embedded in the binary; no second port, no Node at runtime |
| The sign-in page | `/console/login.html` | the API-token card is at `/console/#/token` |
| `fluxctl` | anywhere | on the daemon's host it reads the config; elsewhere it uses `--server URL` (or `FLUXVM_URL`) and a token |
| A TLS proxy or gateway | optional, in front of the daemon | needed to let other machines use passwords safely |

| | Linux | macOS |
|---|---|---|
| Daemon runs as | a systemd service, `fluxvm.service`, as root | a launchd LaunchAgent of your own user |
| Start it | `sudo systemctl enable --now fluxvm` | `fluxctl service install`, or `brew services start zyvorai/tap/fluxvm` if you have an older Homebrew install |
| Restart it | `sudo systemctl restart fluxvm` | `launchctl kickstart -k gui/$(id -u)/dev.zyvor.fluxvm`, or `brew services restart zyvorai/tap/fluxvm` for an older Homebrew install (`fluxctl user add` prints the right one) |
| Config file | `/etc/fluxvm.toml` (the unit passes `--config /etc/fluxvm.toml`) | `~/.config/fluxvm/config.toml`, read when it exists (see [macOS](#macos)) |
| Users file | next to the config: `/etc/fluxvm-users.toml`, mode 0600 | next to the config you chose, mode 0600 |
| State | `/var/lib/fluxvm` | `~/Library/Application Support/FluxVM` |
| Log | `journalctl -u fluxvm` | `~/Library/Logs/fluxvm.log` (LaunchAgent), `/opt/homebrew/var/log/fluxvm.log` (Homebrew) |

Only one of `fluxctl service install` and `brew services` should manage the daemon; `fluxctl service install` refuses when
Homebrew already does (`--force` overrides). The Homebrew formula and the prebuilt macOS tarballs were withdrawn after 0.4.21
(the tap has no `fluxvm` formula; see `packaging/homebrew/README.md`), so only a Homebrew install made earlier has a
`sh.brew.fluxvm` job. If you built from source, use `fluxctl service install`.

## Local sign-in

There are two states, and the daemon decides once, when it starts.

| State | What a request needs |
|---|---|
| No `[[auth.tokens]]`, no users, no OIDC, and `listen` is loopback | nothing: a loopback caller is an anonymous admin |
| Any token, user or OIDC exists | **every** request needs a credential, loopback included (Studio, `fluxctl --server`, scripts, other programs on the same host) |

Consequence: the moment you create the first login or token, any program that talks to the daemon without a token starts
getting `401`. Give it a token first ([API tokens](#api-tokens)).

**There is no default user name or password, and there never will be.** Create the first admin on the machine that runs the
daemon:

```bash
# Linux
sudo fluxctl --config /etc/fluxvm.toml user add alice --role admin
# macOS (no --config needed: ~/.config/fluxvm/config.toml is the default and is created if missing)
fluxctl user add alice --role admin
```

It asks for the password twice at a hidden prompt (or reads the first line of stdin when stdin is not a terminal; never an
argument or an environment variable). The minimum is 12 characters, the maximum 1024 bytes. Only an argon2id hash is stored.
`--role` is `admin` or `read-only` and **defaults to `read-only`** (so say `--role admin` for the first one). `--tenant NAME`
confines a user to one tenant, like `tenant` on a token.

**Restart once after the first user.** The first `user add` writes `auth.users_file` into the config and creates the users file.
The daemon reads its configuration, and whether sign-in is on, when it starts, so restart it once before relying on sign-in;
until then a loopback caller may still be an anonymous admin. `user add` detects this (the config just gained `auth.users_file`,
or this is the first user in an already named file) and prints the exact command for your platform: `sudo systemctl restart
fluxvm`, `launchctl kickstart -k gui/<console uid>/dev.zyvor.fluxvm` for the LaunchAgent, or `brew services restart
zyvorai/tap/fluxvm` for an older Homebrew install (it asks launchd which job is loaded). After that, adding, removing and changing
users needs no restart: the daemon re-reads the users file within a couple of seconds. This is deliberately not automatic: a
running daemon that suddenly started requiring credentials would cut off every program that talks to it without a token, so the
operator picks the moment (give those programs a token first, see [API tokens](#api-tokens)).

Then open `http://127.0.0.1:7788/console/`. Studio sends a signed-out visitor to `/console/login.html`: user name first, then
password.

Managing users (all on the host; on Linux pass `--config /etc/fluxvm.toml` and use `sudo`, on a Mac the default config is used):

| Command | Does |
|---|---|
| `fluxctl user add NAME [--role admin\|read-only] [--tenant T]` | new login; refuses an existing name (case-insensitive) |
| `fluxctl user list [--json]` | names, roles, tenants and where each came from; never hashes |
| `fluxctl user passwd NAME` | new password; that user's open sessions end |
| `fluxctl user remove NAME` | remove; their sessions end within seconds |

A user name is 1 to 64 letters, digits, `.`, `_`, `-` or `@`.

**Roles.** `admin` can do everything (create, stop, delete, exec, build images, change policy). `read-only` can list and read.
They are the same two roles as `[[auth.tokens]]`. Studio disables changing buttons for a read-only sign-in and says why; the
daemon enforces it either way.

**What the sign-in page tells you.**

- *Set up FluxVM Studio*: password login is set up (`auth.users_file` is named) but the file has no user yet. It shows the
  `fluxctl user add` command instead of a form.
- *Need an account?* (collapsed under the form): says to ask an administrator and shows the commands. It reads the same whether
  or not users exist and never lists them.
- *Use an API token instead*: the token card, `/console/#/token`.
- *Incorrect username or password*: the same text for an unknown user and a wrong password.
- *Too many attempts. Try again in 4:32*: a lockout, below.
- A notice that password sign-in is off because the daemon would send passwords over plain HTTP: [direct TLS or a proxy](#remote-access).

**Sessions and cookies.**

- The cookie is `HttpOnly; SameSite=Strict; Path=/`, holding a random session id with an HMAC signature. Its name is
  `fluxvm_session` on loopback over plain HTTP, and `__Host-fluxvm_session` with `Secure` when the daemon terminates TLS itself
  or `auth.trusted_proxy = true`.
- A session ends after 4 hours (240 minutes) without a request (`auth.session_idle_minutes`) or 24 hours in all
  (`auth.session_max_hours`), at sign-out, when the user is removed or changes password, and when `auth.persist_sessions = false` and the daemon restarts. By default the signing key and open sessions are kept in
  `<state_dir>/studio-sessions.json` (mode 0600), so a restart or an upgrade does not sign anyone out; whoever can read
  that file can forge a session, which is the trust level of the config file that already holds the user records. At most 8 sessions per user.
  To change the limits, set them in the `[auth]` table and restart the daemon (the minimum for each is 1):

  ```toml
  [auth]
  session_idle_minutes = 240   # default (4 h); lower it on shared machines, e.g. 30
  session_max_hours = 24       # default; the hard stop, however active the session is
  ```

  Versions before this change defaulted to 30 minutes and 12 hours; a config that sets either value keeps it.
- **Warning before it ends:** within 5 minutes of either limit Studio shows a banner. "Stay signed in" makes a request, which
  moves the idle limit. The 24-hour limit cannot be extended: the banner shows the time and "Sign in again" signs out and returns
  to the same page. When a session has ended anyway, Studio goes to the sign-in page with the route kept, says why ("Your
  session ended after 240 minutes of inactivity"), and brings you back to the page you were on after sign-in. The expiry times
  come from `GET /v1/auth/session` (`idle_seconds`, `max_seconds`, `expires_at`, `now`, all epoch seconds or durations; no ids or tokens).
- **Opening Studio from a link on another site** (Kairon, chat, email): the cookie is `SameSite=Strict`, so the browser does not
  send it on that first navigation. For a `GET` of the Studio page that carries no session cookie and is marked
  `Sec-Fetch-Site: cross-site` with `Sec-Fetch-Mode: navigate`, the daemon answers a tiny page whose script (`/console/hop.js`)
  re-navigates to the same address with `?_hop=1`, a same-origin navigation the browser sends the cookie on. The fragment (the
  route) is kept; `?_hop=1` is removed again once Studio loads and is never repeated, so there is no loop. Nothing about CSRF
  protection changes: API calls still need the cookie, `SameSite=Strict` and the CSRF token, and only the static page is
  involved. Without JavaScript the page falls back to a reload without the route.
- **Your sessions:** Studio, Access and audit, lists your own sign-ins (started, last active, which one is this device) and has
  "Sign out other devices". The API is `GET /v1/auth/sessions`, `DELETE /v1/auth/sessions/{id}` (one, by the opaque short `id` the
  list returns) and `DELETE /v1/auth/sessions` (all except the one in use). They need a cookie session, the DELETEs need the CSRF
  token, and they only ever see or end the signed-in user's own sessions. The list never contains the session id, the cookie or
  the CSRF token. The change is saved to `studio-sessions.json` immediately. Bearer tokens have no sessions to list.
- **CSRF:** a changing request made with the cookie must carry the session's token in `X-CSRF-Token` (Studio fetches it from
  `GET /v1/auth/session`) and an `Origin`, if the browser sends one, that matches the host. A bearer token needs neither.
- On plain `http://127.0.0.1` the cookie has no `Secure` flag. Browsers treat `localhost` and `127.0.0.1` as secure; Safari
  may not, in which case use an ssh tunnel or the HTTPS address.

**Lockout.** Failures are counted per user name (known or not) and per client address. `auth.login_max_failures` (default 5)
for a name, four times that for an address, lock sign-in for `auth.login_lockout_seconds` (default 300), doubling on each repeat
up to one hour. The state is in memory: **restarting the daemon clears every lockout**. An unknown name locks the same way, so
nothing reveals which accounts exist. Bearer tokens keep working during a lockout. If every admin is locked out or forgot the
password, on the host run `fluxctl user passwd NAME` or add a new admin; nobody without host access can reset a password.

Audit lines `auth.login_success`, `auth.login_failed`, `auth.login_locked`, `auth.logout`, `auth.session.revoke` and `auth.session.revoke_others` go to the log and the audit file.

## API tokens

Static tokens are for `fluxctl --server`, scripts and machine clients; OIDC and mTLS also exist
([auth-oidc-mtls.md](auth-oidc-mtls.md)). In the config:

```toml
[[auth.tokens]]
name  = "ci"            # shows in the audit log
token = "<long random string>"
role  = "admin"         # or "read-only"
# tenant = "team-a"     # optional: VMs it creates belong to that tenant
```

Make a token with `openssl rand -hex 32`. The config holds it in plain text, so the file must be mode 0600
(`sudo chmod 600 /etc/fluxvm.toml`). Tokens are read at daemon start: restart after editing.

Use it as a bearer token:

```bash
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7788/v1/vms
fluxctl --server https://studio.example.com --server-token "$TOKEN" list    # or FLUXVM_URL and FLUXVM_TOKEN
fluxctl context add prod --server https://studio.example.com --token-keychain fluxvm-api   # macOS: token stays in the Keychain
```

Prefer the environment variable or a context to `--server-token`: an argument shows in `ps` and your shell history.
`fluxctl context add --token` stores the token in the contexts file; on a Mac `--token-keychain SERVICE` reads it from the
Keychain instead (`security add-generic-password -s SERVICE -a CONTEXT_NAME -w`). Studio asks for the token at
`/console/#/token`; it stays in that tab's session storage and is never put in a URL. Without a valid token or session every
route except `/healthz`, `/readyz`, `/v1/openapi.json`, the sign-in endpoints and the static `/console/` files answers
`401 {"code":"UNAUTHORIZED"}`.

**Service-to-service tokens (the Kairon pattern).** A program on the same host that used to call the daemon anonymously (Kairon's
`kairon-node` is the example) needs its own token before you turn sign-in on. `fluxctl studio publish` makes it: 256 random bits
from `/dev/urandom` in `/etc/fluxvm/studio-service-token-<name>` (mode 0600, root only), a `[[auth.tokens]]` entry named
`kairon` (`--service-token-name`) with role `admin`, and, if Kubernetes is reachable, the Secret `kairon-system/fluxvm-token`
(`--service-token-secret`, key `token`). It is never printed and never on a command line. Do the same by hand: write the token
to a file with mode 0600 owned by the consumer and read it from the file or a Kubernetes Secret, never from a command line.
Consumers read a Secret at start, so give each one the Secret and roll it before the daemon restarts.

**Rotating a token.** `fluxctl token` edits the `[[auth.tokens]]` entries for you:

```bash
fluxctl token list                       # names, roles, tenants; never values
fluxctl token create ci --role admin     # prints the new value once on stdout
NEW=$(fluxctl token rotate ci)           # new value for an existing name; role, tenant and comments are kept
fluxctl token rotate ci --keep-old       # same, and the old value stays valid as ci-previous
fluxctl token revoke old-ci              # remove an entry
```

Rotating the only credential works without `--yes`: it replaces the value, so the daemon is never left without one.

The config is rewritten atomically and left at mode 0600. The value is printed once, alone on stdout (everything else goes to
stderr), and is never an argument, a log line or part of an error. The config has to hold the value itself: the daemon compares
the presented bearer with the stored `token` and has no hashed form. Tokens are read at daemon start, so **every change needs a
restart**; the command prints the exact restart command. `fluxctl token revoke` refuses to remove the last credential unless you
pass `--yes` (with none left, a loopback daemon treats every caller as an anonymous admin).

`create` and `rotate` take `--kube-secret NS/NAME[:KEY]` (key defaults to `token`) to also store the value in a Kubernetes Secret
with `kubectl apply` (the manifest goes on stdin; other keys in the Secret are kept). Nothing touches Kubernetes unless you pass it.

By default the old value works until the restart and the new one only from it. For a zero-downtime change use
`fluxctl token rotate ci --keep-old`: the old value is kept as an entry `ci-previous` (same role and tenant), so after one restart
both work; move every client (and Secret) to the new value, then `fluxctl token revoke ci-previous` and restart again (entries have
no expiry, so nothing ends the overlap by itself). `create ci-next` instead of rotating gives the same overlap under a new name. By hand: add a second `[[auth.tokens]]` entry, restart, move
the clients, delete the old entry, restart. With publish: `sudo fluxctl studio publish --apply --rotate-service-token` makes a new
service token; then roll its consumers.

**If a token leaked.** Remove its `[[auth.tokens]]` entry and restart the daemon now (that is what revokes it; there is no
other list). Create a replacement, give it to the real clients, and read the audit log for what the old name did. A leaked
login password: `fluxctl user passwd NAME` (ends that user's sessions).

## Remote access

Choose in this order. Each step is more exposure than the one before.

| Option | Use it when | Daemon `listen` | TLS comes from |
|---|---|---|---|
| (a) ssh tunnel | you alone, or a few people who already have ssh to the host | stays `127.0.0.1:7788` | ssh itself |
| (b) VPN or private network, then (a) or (c) | a team | stays loopback | the VPN, plus (c) if you want HTTPS names |
| (c) `fluxctl studio publish` | others sign in with a browser | stays loopback | self-signed, Caddy, your certificate or cert-manager |
| (d) a proxy you configure | you already run Caddy or nginx | stays loopback | the proxy |
| (e) direct TLS in the daemon | a small private network, no proxy | non-loopback, `[tls]` set | your certificate files |

**Never** put the daemon's own port (7788) on a public address, over plain HTTP, or with no allow-list. The daemon refuses the
worst cases at start ([what it refuses](#what-the-daemon-refuses)), but a reachable sign-in page is still a target. Use an
allow-list or a VPN, and never expose it anonymously.

### (a) ssh tunnel (the default recommendation)

From the laptop, on macOS or Linux, to a Linux server or a Mac mini:

```bash
ssh -N -L 7788:127.0.0.1:7788 \
    -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -o ServerAliveCountMax=3 \
    alice@server.example.com
```

Then browse to `http://127.0.0.1:7788/console/` and `fluxctl --server http://127.0.0.1:7788 ...` works the same way (with a
token if the daemon requires one). `-N` runs no remote command, `ExitOnForwardFailure=yes` makes ssh exit instead of
sitting idle if the local port cannot be bound, and `ServerAliveInterval` ends a dead tunnel so you notice. Add `-f` to run it
in the background. To reach a Mac mini the same way, turn on Remote Login on it (System Settings, General, Sharing) and use its
user and host name.

If local port 7788 is taken (often a daemon of your own on the laptop), ssh says "Address already in use" and exits
(that is `ExitOnForwardFailure` at work). Use another local port: `-L 17788:127.0.0.1:7788` and open
`http://127.0.0.1:17788/console/`.

### (c) `fluxctl studio publish`

One command, idempotent and reversible; the full list of what it does is in [public-access.md](public-access.md#publishing-studio-fluxctl-studio-publish-the-documented-path).

```bash
fluxctl studio publish --mode proxy --host studio.example.com                  # the plan (dry-run is the default)
sudo fluxctl studio publish --mode proxy --host studio.example.com --apply     # does it, asks to confirm
fluxctl studio status [--json]                                                 # what is published, and does it work
sudo fluxctl studio unpublish [--dry-run] [--yes] [--force]                    # reverses exactly what was recorded
```

- `--mode gateway`: a Kubernetes node with a Gateway API controller (k3s with Kubeza, Envoy Gateway, a Setura controller, ...).
  It creates a Gateway, an HTTPRoute, a Service and EndpointSlice to the node, a socket-activated forwarder so pods can reach
  the loopback daemon, and an nftables table. This is the default on Linux.
- `--mode proxy`: Caddy or nginx on this host (`--proxy caddy|nginx`; it refuses when both or none are installed). This is the
  default and the only mode on macOS.
- Always run without `--apply` first and read the plan. `--dry-run` is accepted and is the default.
- What it changes, each recorded with a backup in `/var/lib/fluxvm/studio-publish.json`: credential file modes; a service token;
  the config (`auth.users_file`, `auth.trusted_proxy = true`, the token entry; comments are kept, the result is linted); the
  first admin; a daemon restart only when needed; the proxy block or gateway objects; a firewall table; TLS.
- Useful flags: `--allow-cidr CIDR` (repeatable; enforced in the Caddy or nginx block, not possible in gateway mode),
  `--tls-cert FILE --tls-key FILE` (your certificate, proxy mode), `--tls-secret NAME`, `--cert-manager-issuer NAME`
  (gateway), `--port N`, `--node-address ADDR`, `--gateway-class NAME`, `--public-interface IF`, `--no-firewall`,
  `--no-kube`, `--skip-admin`, `--admin-name NAME`, `--admin-password-stdin`, `--yes`. `fluxctl studio publish --help` lists all.
- Without `--host` (or `STUDIO_HOST`), a node with a public IPv4 address gets `fluxvm.<ip-with-dashes>.sslip.io`.
- `--apply` needs root, because it writes `/etc`, `/var/lib/fluxvm` and unit files. **On macOS `--apply` is refused** (the plan
  still prints, and names the restart command of the launchd job that is loaded); use the Caddy recipe below.

**Port conflicts on a gateway node (Setura and others).** A gateway controller that maps each listener to a fixed port refuses a
second Gateway on a port another one holds (`PortUnavailable: listen tcp 0.0.0.0:8443: address already in use`). Publish reads
the other Gateways' listener ports and picks the first free one from 9443, or the one you name with `--port` (it refuses a taken
one and names the holder). If the controller's LoadBalancer Service has to carry the port too, publish adds it only with
`--allow-modify-gateway-service` (the Service is shared; its YAML is backed up first; `--gateway-service NAMESPACE/NAME`
names it). A `502` or `404` after publishing usually means the route or Service points at the wrong node address or port: run
`fluxctl studio status`.

**The certificate.** What you get depends on the mode.

| Mode | Certificate |
|---|---|
| gateway | self-signed for the host name (SAN, 90 days) in a `kubernetes.io/tls` Secret, or `--tls-secret NAME`, or `--cert-manager-issuer NAME` |
| proxy with Caddy | Caddy's own: Let's Encrypt for a public name that reaches the host on ports 80 and 443, Caddy's internal CA otherwise |
| proxy with nginx | a self-signed pair under `/etc/fluxvm/studio-tls` (90 days), or your `--tls-cert`/`--tls-key` |

A self-signed certificate makes the browser warn ("Your connection is not private"). The traffic is encrypted, but the browser
cannot tell who you are talking to, so compare the fingerprint first (`openssl x509 -in /etc/fluxvm/studio-tls/tls.crt -noout
-fingerprint -sha256` on the host) and only then accept. To stop the warning, trust the certificate on your own machine:
macOS: `sudo security add-trusted-cert -d -r trustRoot -k /Library/Keychains/System.keychain tls.crt`; Linux: copy it to
`/usr/local/share/ca-certificates/` and run `sudo update-ca-certificates` (Debian, Ubuntu), or `/etc/pki/ca-trust/source/anchors/`
and `sudo update-ca-trust` (Fedora, RHEL). Firefox keeps its own store. For a shared address use a real certificate instead
(`--tls-cert`, `--tls-secret`, cert-manager, or Caddy with a public name). Renew a self-signed one by running
`publish --apply` again (it renews inside 30 days); `studio status` warns at 30 days.

### (d) Reverse proxy by hand: Caddy and nginx

Keep the daemon on loopback. In `fluxvm.toml`:

```toml
[auth]
users_file    = "/etc/fluxvm-users.toml"   # created by `fluxctl user add`
trusted_proxy = true                       # a proxy in front terminates TLS and is the only way in
```

`trusted_proxy = true` (alias `behind_tls_proxy`) makes cookies `Secure` and `__Host-` prefixed, requires
`X-Forwarded-Proto: https` to sign in (otherwise `400 HTTPS_REQUIRED`) and takes the client address from the last
`X-Forwarded-For` entry. So the proxy must **overwrite** those headers, never append, and must be the only way to reach the
daemon. Restart the daemon after editing.

Caddy (Linux `/etc/caddy/Caddyfile`; macOS Homebrew `/opt/homebrew/etc/Caddyfile`), the same block `publish` writes:

```
studio.example.com {
    @denied not remote_ip 203.0.113.0/24
    respond @denied 403
    header Strict-Transport-Security "max-age=31536000"
    reverse_proxy 127.0.0.1:7788 {
        header_up X-Forwarded-For {remote_host}
        header_up X-Forwarded-Proto https
        flush_interval -1
    }
}
```

nginx (`/etc/nginx/conf.d/fluxvm-studio.conf`; Studio's consoles use WebSockets, so keep the `Upgrade` lines):

```
map $http_upgrade $fluxvm_studio_upgrade { default upgrade; "" close; }
server { listen 80; server_name studio.example.com; return 301 https://$host$request_uri; }
server {
    listen 443 ssl;
    http2 on;
    server_name studio.example.com;
    ssl_certificate     /etc/ssl/studio.crt;
    ssl_certificate_key /etc/ssl/studio.key;
    ssl_protocols TLSv1.2 TLSv1.3;
    add_header Strict-Transport-Security "max-age=31536000" always;
    allow 203.0.113.0/24;
    deny all;
    location / {
        proxy_pass http://127.0.0.1:7788;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_set_header X-Forwarded-Proto https;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $fluxvm_studio_upgrade;
        proxy_buffering off;
        proxy_read_timeout 3600s;
    }
}
```

Check with `caddy validate --config /etc/caddy/Caddyfile --adapter caddyfile` or `sudo nginx -t`, then reload (`sudo systemctl
reload caddy|nginx`; macOS: `caddy reload --config /opt/homebrew/etc/Caddyfile --adapter caddyfile`). On macOS,
`brew install caddy` and `brew services start caddy` run it as a service.

### (e) Direct TLS in the daemon

```toml
listen = "0.0.0.0:7788"        # or a specific LAN address
[tls]
cert = "/etc/fluxvm/tls.crt"
key  = "/etc/fluxvm/tls.key"   # mode 0600
# client_ca = "/etc/fluxvm/clients-ca.pem"   # also require client certificates (mTLS)
[auth]
users_file = "/etc/fluxvm-users.toml"
```

The daemon then serves HTTPS itself (rustls), cookies are `Secure`, and password login is allowed beyond loopback without
`trusted_proxy`. A proxy is still the better place for certificate renewal, rate limiting by address and an allow-list. Do not
set `[tls] trust_proxy_headers` unless a proxy that verifies client certificates is the only way in.

### What the daemon refuses

| Situation | What `fluxctl serve` does |
|---|---|
| `listen` is not loopback and there is no token, user or OIDC | refuses to start, naming the fix |
| Users exist, `listen` is not loopback, and there is neither `[tls]` nor `auth.trusted_proxy = true` | refuses to start: `refusing to enable password login: ... plain HTTP` |
| A user's `password_hash` is not argon2id | refuses to start, without echoing it |
| Loopback, users, no TLS | starts; the cookie has no `Secure` flag |

`fluxctl config check` reports the same problems before you restart (`--strict` exits 1 on warnings too; `--offline` skips
checks that look at this machine).

### Firewall notes

The daemon port should be reachable from the proxy only, which on the same host means loopback. If you must open something, open
the proxy's 443, not 7788.

- **Linux, nftables.** Publish loads its own table, `inet fluxvm_studio`, from `/etc/fluxvm/studio-firewall.nft` through
  `fluxvm-studio-firewall.service`; it drops the daemon port on the interfaces it names: the default route's, plus each
  `--public-interface NAME` (repeatable). **Other interfaces are not covered**: publish cannot tell a LAN interface from a pod
  network, and a rule on a pod interface would cut the gateway off from the forwarder, so the plan lists the interfaces that carry
  an address and are not covered, and you add the LAN or VPN ones yourself. It touches no other table. By hand: `nft add rule inet filter input iifname "eth0" tcp dport 7788 drop`
  (adjust the table, chain and interface to yours).
- **Linux, ufw.** `sudo ufw deny in on eth0 to any port 7788 proto tcp`, and `sudo ufw allow from 203.0.113.0/24 to any port 443
  proto tcp` for the proxy. Publish only prints the ufw command; it does not run it.
- **macOS, pf.** Publish applies no firewall rule on a Mac; the daemon on loopback is what protects it. If you listen beyond
  loopback anyway, add `block in proto tcp to any port 7788` to a pf anchor. The macOS application firewall may ask whether
  to allow incoming connections for `fluxctl` or `caddy` the first time. Reaching other machines on the local network can also
  raise macOS's Local Network prompt for the program that connects (System Settings, Privacy and Security, Local Network).
  These prompts are macOS behaviour and were not tested with FluxVM.

## Per platform

### Linux

- The package unit, `packaging/systemd/fluxvm.service`, runs `/usr/local/bin/fluxctl --config /etc/fluxvm.toml serve`.
  Install the config with `sudo install -m 0600 config.example.toml /etc/fluxvm.toml` when it will hold tokens or hashes
  (the install docs use 0644 for the example; once it holds a token, `chmod 0600`).
- **Restart safely:** the unit sets `KillMode=process` and `RuntimeDirectoryPreserve=yes`, so VM processes (QEMU and the
  other runners) survive `sudo systemctl restart fluxvm` and are re-attached. `fluxctl studio publish` checks the unit
  and refuses to restart if the unit says otherwise and VMs run. Check afterwards with `fluxctl ps`.
- Users file: `/etc/fluxvm-users.toml`, mode 0600, written by `fluxctl user`. Secrets from publish: `/etc/fluxvm/`.
- Logs: `journalctl -u fluxvm -f`.
- On a host with OpenRC the service is `rc-service fluxvm restart`; the same settings apply.

### macOS

- The daemon is `fluxctl serve` as your own user, so VMs, Keychain access and the unlocked login session are yours. A
  LaunchAgent starts at login; it needs a logged-in session ([install-macos.md](install-macos.md), [deploy/launchd-notes.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/deploy/launchd-notes.md)).
- **The default config file is `~/.config/fluxvm/config.toml`.** One path, used by everything when you pass neither `--config`
  nor `FLUXVM_CONFIG` (precedence: `--config`, then `FLUXVM_CONFIG`, then this file): `fluxctl serve`, `fluxctl config
  check|path|ls|get|set|unset`, `fluxctl user ...`, `fluxctl studio ...` and `fluxctl service install`. The daemon reads it only
  if it exists, so a Mac without the file runs on built-in defaults exactly as before. `fluxctl serve` and `fluxctl config check`
  print which file they use (or that there is none) on stderr. To make one:

  ```bash
  mkdir -p ~/.config/fluxvm
  touch ~/.config/fluxvm/config.toml && chmod 600 ~/.config/fluxvm/config.toml   # or copy config.example.toml
  fluxctl config check
  fluxctl user add alice --role admin                # creates the file if missing (0600) and the users file next to it
  fluxctl service install                            # the LaunchAgent gets an explicit --config when the file exists
  ```

  `fluxctl user add` tells you to restart the daemon once after the first user and prints the command for the job that runs it.
  `fluxctl service install` writes `--config FILE` into the LaunchAgent when a config file exists (the default counts), so what
  the agent runs with is visible in the plist. **Nothing rewrites an existing install:** a plist that Homebrew wrote
  (`sh.brew.fluxvm`) or an older `fluxctl service install` agent keeps running `fluxctl serve` exactly as it was; the only change
  is the daemon's own lookup, so those daemons now also read `~/.config/fluxvm/config.toml` when it exists. If you ran
  `fluxctl config set` on a Mac before, that file exists and the daemon will now load it: run `fluxctl config check` first.
  The Homebrew service entry (`run [opt_bin/"fluxctl", "serve"]`) needs no change for sign-in any more.
- State is under `~/Library/Application Support/FluxVM`; the run directory is `/tmp/fluxvm-run-<uid>`. The users file sits next
  to the config, mode 0600.
- **Signing:** the VM runner `fluxvm-vz-runner` carries the `com.apple.security.virtualization` entitlement. Do not strip or
  re-sign it, or the `vz` backend cannot start VMs ([macos-signing.md](macos-signing.md)). Sign-in and Studio do not depend on it.
- `fluxctl dashboard` opens the URL in the default browser; `fluxctl dashboard --no-open` only prints it.
- To reach Studio on a Mac mini from elsewhere use the ssh tunnel above. `fluxctl studio publish --mode proxy` has a macOS plan
  (Caddy under `/opt/homebrew/etc`, nginx is only printed) to read; `--apply` is refused there, see [Known gaps](#known-gaps-on-macos).

#### Known gaps on macOS

`fluxctl studio publish --apply` is refused on macOS. It was written for a root-owned `/etc/fluxvm.toml`, `/var/lib/fluxvm` and
`/etc/fluxvm`, for `sudo` and for systemd units, and a Mac daemon is a per-user launchd job (the LaunchAgent from `fluxctl
service install`, or an older Homebrew `sh.brew.fluxvm`). The plan (without `--apply`) still prints, uses the default config path
above and names the restart command of the launchd job that is actually loaded in your login session (found with `launchctl
print gui/<console uid>/<label>`, so it is right under `sudo` too). The dependable path on a Mac is the manual Caddy recipe in
[(d)](#d-reverse-proxy-by-hand-caddy-and-nginx); the firewall is not applied on a Mac at all.

## Troubleshooting

| What you see | Cause and fix |
|---|---|
| `401 Unauthorized` on everything, from `fluxctl` or a script | a token, user or OIDC now exists, so every request needs a credential, loopback too. Send `Authorization: Bearer ...` (`--server-token` / `FLUXVM_TOKEN`), or give the program a token. |
| Studio shows "Set up FluxVM Studio" | `auth.users_file` is named but empty. On the host: `fluxctl user add NAME --role admin` (Linux: `sudo fluxctl --config /etc/fluxvm.toml user add ...`). |
| You created a user but Studio still opens without asking | the daemon decides at start whether sign-in is on; restart it once after the first user. |
| "Too many attempts. Try again in M:SS" | a lockout (5 min, doubling to 1 h), kept in memory. Wait, or restart the daemon, or use a bearer token. |
| `refusing to start: listen = ... is not loopback and no authentication is configured` | add a token, a user or OIDC, or set `listen` back to `127.0.0.1:7788` and use a proxy or tunnel. |
| `refusing to enable password login: ... plain HTTP` | `listen` is not loopback and neither `[tls]` nor `auth.trusted_proxy = true` is set. Fix one of them. |
| Sign-in page says password sign-in is off | the daemon would send passwords over plain HTTP. Same fix, or use the tunnel. |
| Sign-in returns `400 HTTPS_REQUIRED` | `trusted_proxy` is on and the request had no `X-Forwarded-Proto: https`. Open the `https://` address; make the proxy set the header. |
| Direct HTTPS (`[tls]`, no proxy): sign-in returns 403 `CSRF` "cross-site sign-in request refused" although the `Origin` is the address you opened, on versions before this fix | browsers speak HTTP/2 over TLS, which has no `Host` header, and older daemons only compared `Origin` with `Host`. Upgrade; until then put a proxy in front (it speaks HTTP/1.1 to the daemon) or use the ssh tunnel. `curl --http1.1` works either way, which is how to recognise it. |
| Cookie not set or sign-in loops over plain `http://` on a LAN address | by design: beyond loopback a cookie is only set with TLS (`[tls]` or `trusted_proxy` behind HTTPS). Use the HTTPS address or the tunnel. |
| Studio keeps signing me out | the limits are 4 h idle and 24 h in all by default (`auth.session_idle_minutes = 240`, `auth.session_max_hours = 24`; daemons older than this change used 30 min and 12 h, and an explicit setting always wins). A laptop that sleeps or a tab left open longer than the idle limit ends the session, because nothing refreshes it while the machine is asleep. Raise the values in `[auth]` and restart, then check `GET /v1/auth/session` (`idle_seconds`, `max_seconds`) after signing in again. Studio warns 5 minutes ahead, and its sign-in page says why you were signed out. |
| Opening Studio from a link in another app shows the sign-in page, or looks signed out until reload | `SameSite=Strict` withholds the cookie on a cross-site navigation. Current daemons bounce through a one-step same-origin hop (`/console/hop.js`) so it works; on an older daemon reload the page, or open Studio first. Do not loosen the cookie to `Lax`. |
| Signed out after a while (other causes) | the user was removed or changed password, or you set `auth.persist_sessions = false` and the daemon restarted. By default sessions persist in `<state_dir>/studio-sessions.json`, so a restart or upgrade does not sign anyone out. |
| Browser certificate warning | a self-signed certificate. [Trust it](#c-fluxctl-studio-publish) after comparing the fingerprint, or use a real certificate. |
| `Address already in use` starting an ssh tunnel | something already uses local port 7788 (often your own daemon). Use `-L 17788:127.0.0.1:7788`. |
| `502`/`404` from a gateway or proxy | the upstream is wrong or the daemon is down: `curl -s http://127.0.0.1:7788/healthz` on the host, then `fluxctl studio status`. |
| `PortUnavailable ... address already in use` on a Gateway | another Gateway holds that listener port; publish picks a free one, or pass `--port`. |
| 403 `CSRF` on a changing request with a cookie | the request lacks `X-CSRF-Token`, or its `Origin` is not the host. Studio does this itself; for a script use a bearer token. |
| Studio says "This daemon is older than Studio" | the daemon has no route the page wants (a 404 for a newer endpoint). Upgrade the daemon to the Studio's version; the rest of the page works. |
| Something else is wrong | Studio, Platform, Govern, Self-test (`#/studio-test`), `fluxctl self-test [--fix] [--json]`, `fluxctl doctor`, then `fluxctl support-bundle` ([support-bundle.md](support-bundle.md)) for a file to send to a maintainer. |

The self-test page (`/console/#/studio-test`) sends read-only requests for each route Studio uses against the daemon you are
connected to and says which differ. `fluxctl self-test` is the command-line check of the install itself. `fluxctl
support-bundle` writes `~/fluxvm-support-<timestamp>.tar.gz` (readable by you only, secrets removed, works with the daemon down);
`--list` shows what it would include.

## See also

[public-access.md](public-access.md) (publish in full, undoing it, limits), [ui.md](ui.md) (what Studio covers),
[auth-oidc-mtls.md](auth-oidc-mtls.md) (OIDC and mTLS), [install.md](install.md), [install-macos.md](install-macos.md),
[macos.md](macos.md), [troubleshooting.md](troubleshooting.md).
