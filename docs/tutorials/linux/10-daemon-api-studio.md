# 10. Daemon, REST API and Studio

**Goal:** run `fluxctl serve`, protect it with tokens, drive it remotely, and open the web UI.

## Start the daemon

In a second terminal with the same `T` and `FLUXVM_CONFIG`:

```bash
fluxctl serve
```

It logs `API listening listen=127.0.0.1:47788`.

```bash
U=http://127.0.0.1:47788
curl -s $U/healthz       # {"ok":true}
curl -s $U/readyz        # {"ok":true,"kvm":true,"state_dir":"...","dataplane":{...},"secure_containers":{...}}
```

The daemon expires `ttl_seconds` VMs, refills warm pools, rolls back interrupted operations and serves the API and UI.

`fluxctl status` shows `FluxVM: OK (127.0.0.1:47788)` when a daemon answers there, and `daemon not running` when none does.
Builds up to 0.4.26-rc.2 print `OK` either way: there, use `curl $U/healthz`, `fluxctl healthz` or `fluxctl doctor`.

For a permanent service use the systemd unit ([chapter 01](01-install.md#optional-run-it-as-a-system-service)).

## Authentication

With no tokens configured on a loopback address, authentication is **off**: anyone who can connect to the port, including
every local user, is an administrator. A non-loopback `listen` without tokens makes the daemon refuse to start.

Add tokens to the config and restart the daemon:

```bash
cat >> $T/fluxvm.toml <<EOF

[[auth.tokens]]
name = "tutorial-admin"
token = "$(openssl rand -hex 24)"
role = "admin"

[[auth.tokens]]
name = "tutorial-viewer"
token = "$(openssl rand -hex 24)"
role = "read-only"
EOF
chmod 600 $T/fluxvm.toml
```

The API is plain HTTP unless you configure TLS. Before exposing it beyond loopback, read
[mTLS and OIDC](../../auth-oidc-mtls.md) and [PRODUCTION.md](../../PRODUCTION.md) (**not run while writing this**). Tenants
and quotas: [production tutorial](../production/01-readyz-tenant-auth.md).

## REST

```bash
export FLUXVM_TOKEN=<the admin token from the config>
A="Authorization: Bearer $FLUXVM_TOKEN"
curl -s -H "$A" $U/v1/vms
curl -s -H "$A" "$U/v1/vms?label=env%3Ddev"                                    # {"items":[...]}
curl -s -H "$A" -H 'Content-Type: application/json' -d @$T/vm.json $U/v1/vms   # create (change name and port first)
curl -s -H "$A" -X POST  $U/v1/vms/<id>/stop
curl -s -H "$A" -X PATCH -H 'Content-Type: application/json' -d '{"labels":{"app":"web"}}' $U/v1/vms/<id>
curl -s -H "$A" -X DELETE $U/v1/vms/<id>                                       # 204
```

The create body is the same JSON as a spec file. What the roles may do:

```console
no token:            401 {"error":"missing or invalid bearer token","code":"UNAUTHORIZED"}
read-only GET:       200
read-only POST:      403 {"error":"admin role required","code":"FORBIDDEN"}
```

The full machine-readable description is at `/v1/openapi.json` (OpenAPI 3.1.0, 140 paths on the test build). Other useful
routes: `/v1/quotas/me`, `/v1/events`, `/v1/audit`, `/v1/stats`, `/v1/usage`, `/v1/backups`, `/v1/pools`,
`/v1/images/catalog`, `/v1/network/groups`, `/v1/doctor` and `/metrics` (Prometheus text; needs a token when auth is on).

```console
$ curl -s -H "$A" $U/v1/quotas/me
{"token":"tutorial-admin","unlimited":false,"limits":{"max_vms":null,"max_memory_mib":null},"usage":{...}}
$ curl -s -H "$A" $U/metrics | grep fluxvm_vms_total
fluxvm_vms_total{status="running"} 1
```

Reference: [REST API](../../api.md).

## The CLI as a client

Without `--server` or a context, many commands work on the local state directory directly. When a daemon owns that
directory, prefer going through it. `FLUXVM_TOKEN` supplies the token; contexts save the address and token:

```bash
fluxctl context add tut --server $U --token "$FLUXVM_TOKEN"
fluxctl context use tut
fluxctl context current
fluxctl -o table context list          # CURRENT NAME SERVER TOKEN
fluxctl -o table list                  # now goes to the daemon
fluxctl --context local list           # bypass the context for one command
fluxctl context unset
fluxctl context delete tut
```

Contexts live in `~/.config/fluxctl/contexts.json`, token included, so keep that file private. One-off form:
`fluxctl --server URL --server-token TOKEN list`. With a read-only token, a change is refused:

```console
POST /v1/vms/<id>/stop: 403 Forbidden: admin role required
```

Not every command can run against a remote server. For example `sandbox create` with `--server` answers
`this sandbox command is not available with --server`.

For a remote host without exposing the port, an SSH tunnel is enough:
`ssh -N -L 47788:127.0.0.1:47788 you@host` (**not run while writing this**).

## Studio, the web UI

```bash
fluxctl dashboard --no-open            # http://127.0.0.1:47788/console/
```

Open that URL in a browser (through the SSH tunnel for a remote host). When tokens are configured the sign-in card asks for
one; it is kept in the tab's session storage and never put in the URL. The page loaded over HTTP while writing this; **the
UI itself was not clicked through in a browser**. According to [the UI guide](../../ui.md) it covers Home, Overview,
Machines (create, console, connect, network, storage, protect), Agent sandboxes, Agent sessions, Network, Images, Volumes,
Backups, Host, and Access and audit. Press Ctrl+K to search.

## What can go wrong

| You see | Fix |
|---|---|
| `401 missing or invalid bearer token` | set `FLUXVM_TOKEN`, or check the context |
| `403 admin role required` | you are using a read-only token |
| `could not reach the FluxVM daemon` | start `serve`; check `listen` and `--server` |
| address already in use | another daemon has the port; change `listen` |

Next: [observability](11-observability.md).
