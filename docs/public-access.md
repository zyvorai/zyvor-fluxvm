# Letting other people use Studio: sign-in, TLS and exposure

FluxVM Studio (`/console/`, served by `fluxctl serve`) can create, stop and delete virtual machines, open shells in them and
read their data. **A reachable sign-in page is a high-value target.** Treat this page as the minimum, not the goal.

> Status: this was built and tested on a developer machine (unit and integration tests, headless Chrome against a loopback daemon).
> It has not been run behind a real Kubernetes Gateway, Caddy or nginx, or on the public internet. Review the generated manifests
> before applying them.

## The security model in plain words

- **Who can do what.** A Studio user has a role: `admin` (changes things) or `read-only` (looks), and optionally a `tenant`. These
  are the same roles and tenants as `[[auth.tokens]]`. Bearer tokens, OIDC and mTLS keep working unchanged for the API and `fluxctl`.
- **Passwords.** Only an argon2id hash (19 MiB, 2 passes) is stored, in `auth.users_file` (mode 0600) or inline. `fluxctl user`
  reads the password from a hidden prompt or from stdin, never from an argument or an environment variable, and never prints or logs
  it. There is no default or sample password anywhere. Minimum length 12.
- **Sessions.** A successful login sets an `HttpOnly`, `SameSite=Strict` cookie holding a random session id with an HMAC signature. The id
  keys a table in the daemon's memory, which is also the revocation list. The signing key is generated at start and never stored, so
  restarting the daemon signs everyone out. A session ends after 30 minutes idle or 12 hours in all, at logout, and when the user is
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
`https://` address). The running daemon re-reads the users file within a couple of seconds, so no restart is needed. If password login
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

## Recommended setup

1. **Keep the daemon on loopback and put a TLS proxy in front** (non-Kubernetes host), or use the gateway pattern below.
2. **Restrict who can reach it**: a VPN (WireGuard, Tailscale) or an IP allow-list for the office range, at the proxy and at a firewall.
   Do not publish Studio on the open internet if you can avoid it.
3. Create users: `sudo fluxctl --config /etc/fluxvm.toml user add alice --role admin` (prompts twice). Add `--role read-only` for
   people who only look. Piping works too: `printf '%s\n' "$PW" | fluxctl user add bob` where `$PW` comes from your secret store.
4. Set `[auth] trusted_proxy = true` and restart. Check `fluxctl config check`.
5. Prefer read-only users for everyone who does not need to change things; consider `[[auth.mfa]]` for tokens used by automation.

`fluxctl user list` shows names, roles and tenants (never hashes). `user remove NAME` and `user passwd NAME` take effect within a few
seconds with no restart and end that user's sessions.

## A reverse proxy with TLS (not Kubernetes)

`fluxctl service expose proxy --host studio.example.com --allow-cidr 203.0.113.0/24` prints, and does not apply, a Caddy block and an
nginx block. Both: terminate TLS (Caddy gets its own certificate; nginx uses certificate and key *paths*, so no secret is in the text),
allow only the listed networks, overwrite `X-Forwarded-For` and set `X-Forwarded-Proto: https` (never append: a client must not be able
to name its own address), turn buffering off for server-sent events and terminals, and set HSTS. The daemon stays on `127.0.0.1:7788`.

## Kubernetes Gateway API

For a cluster that should serve Studio for a FluxVM node through its gateway:

`fluxctl service expose gateway --host studio.example.com --node-address 10.0.0.5 --gateway-class <yours> --tls-secret studio-tls --from-cidr 10.244.0.0/16`

prints a `Service` without a selector, an `EndpointSlice` that points at the node address and the FluxVM port, a `Gateway` (HTTPS
listener, certificate by Secret *name*) and an `HTTPRoute`, plus the daemon settings and the host firewall rule. Things that must be true:

- **The daemon must listen on an address the pods can reach** (`listen = "10.0.0.5:7788"`), not loopback, with `auth.trusted_proxy = true`.
- **A host firewall rule must limit that port to the gateway's data plane** (the printed nftables / ufw / pf lines, with your pod or node
  CIDRs). `trusted_proxy` trusts `X-Forwarded-*` from whoever connects, so any other client that could reach the port could forge a
  client address (which defeats the per-address limit) and the HTTPS check. The daemon logs a warning when it listens beyond loopback with
  `trusted_proxy`; `config check` does too.
- **Creating the TLS Secret is yours**: `kubectl create secret tls studio-tls --cert=... --key=...`, or cert-manager. Nothing in the
  output contains a key.
- Gateway API has no portable client-IP allow-list. Use your gateway's own policy (for example Envoy Gateway `SecurityPolicy`) or a cloud
  firewall on the load balancer, and the allow-list in the output is only a reminder of the networks you named.
- Check the gateway sets `X-Forwarded-For` and `X-Forwarded-Proto` (Envoy-based ones do). Studio refuses to sign in without the latter.

`fluxctl service install --expose gateway|proxy ...` (macOS LaunchAgent) prints the same text to stderr after installing.
`fluxctl` never applies any of it.

## Built-in TLS instead of a proxy

`[tls] cert = ... key = ...` makes the daemon serve HTTPS itself (rustls); cookies are then `Secure`, and password login is allowed
beyond loopback without `trusted_proxy`. Add `client_ca` for mTLS. A proxy or gateway is still the better place for certificate renewal,
rate limiting by address and an allow-list.

## Limits worth knowing

- Sessions are in memory: a restart signs everyone out, and there is one daemon's worth of sessions (no sharing between nodes).
- One shared client address (an office behind NAT) shares the address counter; raise `login_max_failures` if that bites.
- Passwords are checked with argon2id on a worker thread, at most 4 at a time, so a flood of logins slows sign-in rather than the API.
- Fleet central and Kairon have their own sign-in; this page is about the node daemon's Studio.
