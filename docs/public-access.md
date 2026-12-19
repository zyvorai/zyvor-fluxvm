# Letting other people use Studio: sign-in, TLS and exposure

FluxVM Studio (`/console/`, served by `fluxctl serve`) can create, stop and delete virtual machines, open shells in them and
read their data. **A reachable sign-in page is a high-value target.** Treat this page as the minimum, not the goal.

> **Start with [studio-access.md](studio-access.md)**: one page for Linux and macOS covering local sign-in, API tokens, the ssh
> tunnel, publishing, firewalls and troubleshooting, with a three-path quick start. This page goes deeper on publishing.
>
> Quick start, same three paths: local only (`fluxctl dashboard`); ssh tunnel (`ssh -N -L 7788:127.0.0.1:7788 -o ExitOnForwardFailure=yes
> USER@HOST`, then open `http://127.0.0.1:7788/console/`); published with a login (`fluxctl studio publish --mode proxy|gateway --host NAME`,
> read the plan, then add `--apply`).

> Status: `fluxctl studio publish` is tested against a fake host (recorded systemctl, kubectl, curl, ip, nft, openssl and ss over fixture
> trees): plans, idempotency, rollback, unpublish, secret handling and port conflicts. It has not been run against a real cluster, gateway
> controller or daemon yet. Read the plan, run it on a test host first, and expect to adjust.

## The security model in plain words

- **Who can do what.** A Studio user has a role: `admin` (changes things) or `read-only` (looks), and optionally a `tenant`. These
  are the same roles and tenants as `[[auth.tokens]]`. Bearer tokens, OIDC and mTLS keep working unchanged for the API and `fluxctl`.
- **Passwords.** Only an argon2id hash (19 MiB, 2 passes) is stored, in `auth.users_file` (mode 0600) or inline. `fluxctl user`
  reads the password from a hidden prompt or from stdin, never from an argument or an environment variable, and never prints or logs
  it. There is no default or sample password anywhere. Minimum length 12.
- **Sessions.** A successful login sets an `HttpOnly`, `SameSite=Strict` cookie holding a random session id with an HMAC signature. The id
  keys a table in the daemon's memory, which is also the revocation list. The signing key is generated at start and never stored, so
  restarting the daemon signs everyone out. A session ends after 4 hours idle or 24 hours in all (`auth.session_idle_minutes` / `auth.session_max_hours`), at logout, and when the user is
  removed or their password changes.
- **CSRF.** Changing requests made with the cookie need the session's CSRF token in `X-CSRF-Token`, and an `Origin` (if sent) that matches
  the host. `SameSite=Strict` is a second layer. Requests with a bearer token are not affected.
- **Guessing.** Failures are counted per user name (existing or not) and per client address; after 5 for a name (20 for an address)
  there is a lockout of 5 minutes, doubling on each repeat up to an hour. An unknown user costs the same argon2 work and gets the same
  answer as a wrong password. The lockout also applies to a name that does not exist, so it does not reveal accounts. A
  consequence to accept: someone who knows a user name can lock that user out for a few minutes; the client-address limit and the
  allow-list below are what stop the guessing itself.
- **Audit.** `auth.login_success`, `auth.login_failed`, `auth.login_locked` and `auth.logout` go to the log and the audit file with the
  user name and client address.

## First sign-in

**There is no default account and no default password, and there never will be.** A fresh FluxVM has no Studio users; you create the
first one on the machine that runs the daemon:

```
sudo fluxctl --config /etc/fluxvm.toml user add <name> --role admin     # asks for a password, twice, hidden
```

Pick the name yourself. The command prints where to sign in (`http://127.0.0.1:7788/console/` on loopback, otherwise your proxy's
`https://` address). The running daemon re-reads the users file within a couple of seconds, so changing users needs no restart. The first time, though,
`user add` also writes `auth.users_file` into the config, and the daemon reads its configuration (and so whether sign-in is on) only at
start: restart it once after the first user. `user add` says so and prints the exact command for the platform: `sudo systemctl restart fluxvm`
on Linux; on a Mac `launchctl kickstart -k gui/$(id -u)/dev.zyvor.fluxvm` for the LaunchAgent from `fluxctl service install`, or
`brew services restart zyvorai/tap/fluxvm` for a Homebrew install (it looks up which job is loaded rather than guessing). Until the restart a loopback
caller may still be an anonymous admin; the restart is also when sign-in starts being required. A Mac has no `/etc/fluxvm.toml`: the default
config there is `~/.config/fluxvm/config.toml`, which the daemon, `fluxctl config`, `user` and `studio` all use when you pass no
`--config` ([studio-access.md](studio-access.md#macos)). If password login
is set up (`auth.users_file` is named) but the file has no users yet, Studio's sign-in page (`/console/login.html`) shows a setup
panel with that command instead of a form, `fluxctl serve` logs the same hint at start, and `fluxctl config check` reports it.
On a non-loopback listen with no way in at all the daemon refuses to start and the message says what to run.

- **More people:** `fluxctl user add <name> --role read-only` (or `admin`). The sign-in page has a collapsed "Need an account?" that
  tells people to ask an administrator and shows the two commands. It says the same thing whether or not any user exists and never
  lists users.
- **Forgot a password:** an administrator with access to the host runs `fluxctl user passwd <name>`. That ends the user's sessions.
- **Every admin forgot theirs, or is locked out:** on the host, run `sudo fluxctl --config /etc/fluxvm.toml user passwd <name>`, or
  `user add` a new admin, or edit or delete the users file (`auth.users_file`, default `fluxvm-users.toml` next to the config); the
  daemon notices within seconds. A lockout lasts 5 minutes (doubling on repeats, up to an hour) and lives in memory, so restarting the
  daemon clears every lockout immediately. Bearer tokens in `[[auth.tokens]]` keep working throughout.
- **Prefer a token:** the sign-in page links to "Use an API token instead" (`/console/#/token`); the token is an `[[auth.tokens]]`
  value from the config.
- **Without access to the host nobody can reset a password**, by design: there is no emailed link and no recovery question. If you
  cannot reach the machine, you cannot get in through Studio.

## What the daemon refuses

| Situation | What `fluxctl serve` does |
|---|---|
| `listen` is not loopback and there is no token, no user and no OIDC | refuses to start, naming the fix |
| Users exist, `listen` is not loopback, and there is neither `[tls]` nor `auth.trusted_proxy = true` | refuses to start: passwords and cookies would cross the network as plain HTTP |
| A user's `password_hash` is not argon2id (for example someone pasted a password) | refuses to start, without echoing the value |
| Loopback, users, no TLS | starts; the cookie has no `Secure` flag (browsers treat `localhost` as secure; Safari does not) |
| `trusted_proxy = true` | the cookie is `Secure` and `__Host-` prefixed; login needs `X-Forwarded-Proto: https`; `X-Forwarded-For` (last entry) names the client |

`fluxctl config check` reports the same problems before you restart. If the daemon is somehow reached over plain HTTP anyway, the
sign-in page and `/v1/auth/session` say password sign-in is off and the form is not shown.

## Publishing Studio: `fluxctl studio publish` (the documented path)

One command does what used to be a page of manual steps. It prints a plan first and changes nothing until you add `--apply`:

```
fluxctl studio publish --mode gateway --host studio.example.com            # the plan (dry-run is the default)
sudo fluxctl studio publish --mode gateway --host studio.example.com --apply
fluxctl studio status                                                         # what is published, and whether it works
sudo fluxctl studio unpublish                                                 # reverses exactly what publish recorded
```

`--mode gateway` is for a node of a Kubernetes cluster with a Gateway API controller (k3s with Kubeza, Envoy Gateway, a Setura
controller, ...). `--mode proxy` is for a plain Linux host with Caddy or nginx. **On a Mac only the plan works:** `--apply` is refused
there (it was written for root-owned `/etc` and systemd, and a Mac daemon is a per-user launchd job, your own LaunchAgent or
Homebrew's), and the plan names the restart command for the job that is actually loaded. On a Mac use the manual Caddy recipe in
[studio-access.md](studio-access.md#d-reverse-proxy-by-hand-caddy-and-nginx). Everything is **idempotent** (run it again
and it changes nothing), every file it edits is **backed up** first, and every change is listed in
`/var/lib/fluxvm/studio-publish.json` so that `unpublish` can undo it. That file holds paths and hash prefixes, never a credential.

### What `--apply` does, in order

1. **Looks first (read-only).** The platform, whether `listen` is loopback, which processes and Kubernetes workloads talk to the
   daemon, the GatewayClasses, the ports other Gateways use, the node address pods can reach, the public interface and address,
   how many VMs are running. It refuses, and says why, on anything unsafe: a non-loopback `listen`, a missing config, no Kubernetes
   API in gateway mode, no `systemd-socket-proxyd`, a restart that would kill VMs.
2. **Service token for machine clients.** Turning on sign-in turns authentication ON for **every** request, loopback included, so a
   client that talks to the daemon without a token (Kairon's `kairon-node` is the example that broke) gets 401. Publish therefore
   makes a token first (`[[auth.tokens]] name = "kairon" role = "admin"`; name with `--service-token-name`), 256 random bits from
   `/dev/urandom`, written to `/etc/fluxvm/studio-service-token-<name>` (mode 0600, root only). It is never printed, never on a
   command line, never in the state file. If Kubernetes is reachable it creates or updates the Secret `kairon-system/fluxvm-token`
   (`--service-token-secret NAMESPACE/NAME`, key `token`) from that file. **Rollout order:** workloads read a Secret when they start, so give
   each consumer the Secret and roll it (`kubectl rollout restart`) before the daemon restarts. While a detected consumer has no token
   publish **refuses `--apply`** unless you pass `--i-have-updated-clients`. A token already in your config is adopted, not replaced;
   a file and a config entry that differ are never overwritten (`--rotate-service-token` makes a new one).
3. **Modes.** The config, the users file, token files and the TLS key must be mode 0600. Publish fixes a config that holds a token and
   is world-readable, and `studio status` reports any such file.
4. **The daemon's configuration**, edited with comments and layout preserved: `auth.users_file`, `auth.trusted_proxy = true` and the
   token entry. The result is checked with the same linter as `fluxctl config check` before anything is written.
5. **The first admin.** There is no default account. On a terminal publish asks for a name and a hidden password (twice). It never
   takes a password from a flag or the environment; `--admin-password-stdin` (with `--admin-name`) reads one line from stdin when
   you say so explicitly. With no terminal and no user it refuses and tells you what to do; `--skip-admin` publishes anyway and Studio
   shows the setup panel until you run `sudo fluxctl user add NAME --role admin`.
6. **Restart, safely.** Only if the config changed. It says how many VMs are running (the unit's `KillMode=process` keeps QEMU
   children alive across a restart; if the unit says otherwise and VMs run, publish refuses), waits for `/healthz`, and on failure
   restores the config and restarts again.
7. **Gateway mode: pod-network reachability without moving the daemon off loopback.** (Moving `listen` breaks local clients.) A
   systemd socket-activated forwarder: `fluxvm-studio-proxy.socket` (`ListenStream=<node-address>:7788`, `FreeBind=true`) and
   `fluxvm-studio-proxy.service` (`systemd-socket-proxyd 127.0.0.1:7788`, `NoNewPrivileges`, `PrivateTmp`). The node address is
   found on `cilium_host`, `cni0`, `flannel.1` or `docker0`, or given with `--node-address`.
   **Proxy mode:** a Caddy or nginx block (`--proxy caddy|nginx`, `--allow-cidr`, your certificate with `--tls-cert/--tls-key`),
   validated (`nginx -t`, `caddy validate`) before it is reloaded.
8. **Firewall that survives a reboot.** A dedicated nftables table `inet fluxvm_studio` that drops the daemon port on the interfaces it
   names: the default route's, plus any you give with `--public-interface` (repeatable). It does **not** cover other interfaces:
   publish cannot tell a LAN interface from a pod network, and dropping on a pod interface would cut the gateway off from the
   forwarder. The plan lists the interfaces that carry an address and are not covered; add `--public-interface NAME` for a LAN or
   VPN one. The daemon itself stays on loopback, so this is a second layer. The table is loaded by a small oneshot unit
   `fluxvm-studio-firewall.service`. It does not edit `/etc/nftables.conf` and touches no other table. Without `nft` it says "not
   applied" (and names the ufw command); macOS gets a pf note.
9. **TLS.** A self-signed certificate for the host name (SAN, 90 days, key 0600, never printed) in a `kubernetes.io/tls` Secret; or
   `--tls-secret NAME` to use a Secret you made; or `--cert-manager-issuer NAME` (needs cert-manager; `--cert-manager-issuer-kind`).
   Renewal: run `publish --apply` again (it renews inside 30 days); `studio status` warns at 30 days.
10. **Gateway objects.** Namespace (`fluxvm-system`), a Service without selector and an EndpointSlice to the node address, a Gateway
    (HTTPS, your host, TLS terminate) and an HTTPRoute with no request timeout. The GatewayClass is the one that is Accepted
    (`--gateway-class`). **Port allocation:** a controller that maps each listener to a fixed pod port refuses a second Gateway on a
    taken one (`PortUnavailable: listen tcp 0.0.0.0:8443: address already in use`), so publish reads the other Gateways' listener
    ports and picks a free one (9443 by default, or `--port`). If the controller's LoadBalancer Service has to carry the port too,
    publish adds it **only with `--allow-modify-gateway-service`** (the Service is shared infrastructure; its YAML is backed up first;
    `--gateway-service NAMESPACE/NAME` names it). It then waits (`--wait-seconds`, default 120) for `Programmed=True`, prints the reason
    and message if it does not happen, and removes what it created.
11. **Verify**, also run by `studio status`: the daemon is healthy, the session endpoint says `login_enabled`, an unauthenticated
    `/v1/vms` is 401, the https URL serves the sign-in page with its CSP headers, plain http on the gateway port is refused, the daemon
    port is **not** reachable on the node's public address, the service token works, the number of running VMs is unchanged, the
    certificate is not close to expiry, and no credential file is readable by others.

Without `--host` (or `STUDIO_HOST`) a node with a public IPv4 gets `fluxvm.<ip-with-dashes>.sslip.io`.

### Who can reach it: `--allow-cidr`

In proxy mode `--allow-cidr` is written into the Caddy/nginx block and enforced there. In **gateway mode it cannot be enforced by this
command**: the node only sees the gateway's pods, not the visitors. The plan says so; use your gateway controller's client-IP policy
(for example Envoy Gateway `SecurityPolicy`) or the load balancer's cloud firewall. `--from-cidr` limits which networks may use the forwarder
port on the node (the gateway's pod network); everything else but loopback is dropped there.

### Unattended and installer use

```
sudo fluxctl studio publish --mode gateway --host studio.example.com --apply --yes --skip-admin
curl -fsSL .../install.sh | sudo STUDIO_EXPOSE=gateway STUDIO_HOST=studio.example.com bash -s -- --service
fluxctl service install --expose proxy --host studio.example.com            # macOS LaunchAgent, then the plan
```

`install.sh --service --studio-expose gateway|proxy` (or the environment variables `STUDIO_EXPOSE`, `STUDIO_HOST`) publishes after the
daemon is up; `--studio-plan` only prints the plan. The first admin password is asked at `/dev/tty`; with no terminal the admin is skipped and the
command to create it is printed. Publishing is never the default: it happens only when you pass the flag or the variable.

### Still yours

The first admin password (interactive by design); deciding who may reach the address (VPN, allow-list); giving consumers the service token and
rolling them; DNS for a name that is not sslip.io; renewing or replacing the self-signed certificate; the legacy
`fluxctl service expose gateway|proxy`, which only prints manifests and applies nothing, remains for reviewing text.

### Undoing it

`sudo fluxctl studio unpublish` (or `--dry-run` first) reverses the recorded changes, newest first: the config comes back **byte for byte**
from its backup (and its mode), created files and units are removed, the nft table is deleted, the Kubernetes objects are deleted, a port added to a shared
Service is taken out again. A file that was edited after publish wrote it is not overwritten unless you pass `--force` (a copy of your later edits is kept).
Files that hold credentials are copied to the backup directory (0600) before they are removed. Restart the daemon afterwards to apply the restored config.

## Doing it by hand (what the command automates)

1. Keep the daemon on loopback and put a TLS proxy or gateway in front; restrict who can reach it.
2. Create users: `sudo fluxctl --config /etc/fluxvm.toml user add alice --role admin` (prompts twice). Piping works too:
   `printf '%s\n' "$PW" | fluxctl user add bob`.
3. Set `[auth] trusted_proxy = true` and restart. Check `fluxctl config check`.
4. If anything talks to the daemon anonymously, give it a token **before** you do step 3: sign-in turns auth on for every request.
5. Prefer read-only users for everyone who does not need to change things; consider `[[auth.mfa]]` for tokens used by automation.

`fluxctl user list` shows names, roles and tenants (never hashes). `user remove NAME` and `user passwd NAME` take effect within a few
seconds with no restart and end that user's sessions.

## Printed manifests (legacy)

`fluxctl service expose gateway|proxy ...` prints Caddy, nginx, Gateway API and firewall text for review and applies nothing; it
predates `studio publish` and does not know about the service token, the forwarder or port conflicts. Prefer `studio publish`.
The manual-gateway notes that still hold: the TLS Secret is yours to create (`kubectl create secret tls`), Gateway API has no portable
client-IP allow-list, and Studio refuses to sign in without `X-Forwarded-Proto: https` from the gateway.

## Built-in TLS instead of a proxy

`[tls] cert = ... key = ...` makes the daemon serve HTTPS itself (rustls); cookies are then `Secure`, and password login is allowed
beyond loopback without `trusted_proxy`. Add `client_ca` for mTLS. A proxy or gateway is still the better place for certificate renewal,
rate limiting by address and an allow-list.

## Limits worth knowing

- Sessions are in memory: a restart signs everyone out, and there is one daemon's worth of sessions (no sharing between nodes).
- One shared client address (an office behind NAT) shares the address counter; raise `login_max_failures` if that bites.
- Passwords are checked with argon2id on a worker thread, at most 4 at a time, so a flood of logins slows sign-in rather than the API.
- Fleet central and Kairon have their own sign-in; this page is about the node daemon's Studio.
