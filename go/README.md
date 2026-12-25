# FluxVM Go SDK

A standard-library-only Go client for the FluxVM agent-sandbox API
(`/v1/sandboxes`). It mirrors the [Python SDK](https://github.com/zyvorai/zyvor-fluxvm/blob/main/python/README.md): same
surface, same semantics, Go 1.21+. You need a running daemon (`fluxctl serve`, `127.0.0.1:7788` by default).

```bash
go get github.com/zyvorai/zyvor-fluxvm/go@main     # no go/vX.Y.Z release tag exists yet, so this pins a commit
```

The module was `github.com/zyvorai/fluxvm/go` before the repository was renamed: update `go.mod` and imports if you
used it.

**This is not open-source software.** The [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE)
allows 60 days of evaluation and use on up to 3 nodes, production included, without an Order ([Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md)); beyond that a paid Order is required.

```go
import "github.com/zyvorai/zyvor-fluxvm/go"

c := fluxvm.NewClient("http://127.0.0.1:7788",
    fluxvm.WithToken(os.Getenv("FLUXVM_TOKEN")),
    fluxvm.WithTimeout(30*time.Second))

sb, err := c.CreateSandbox(ctx, fluxvm.CreateSandboxRequest{Template: "python"})
if err != nil { log.Fatal(err) }
defer sb.Delete(ctx)

res, _ := sb.Run(ctx, "echo hello")          // res.Stdout == "hello\n"
_ = sb.WriteFile(ctx, "/workspace/a.py", []byte("print(1)"), fluxvm.WithMode(0o644))

// What did the agent change?
_, _ = sb.Baseline(ctx, []string{"/workspace"})
// ... run the agent ...
ch, err := sb.Changes(ctx, nil)               // ch.Added / Modified / Deleted
```

## API

Every call takes a `context.Context`.

| Go | Server route |
|---|---|
| `NewClient(baseURL, opts...)`; `WithToken`, `WithTimeout`, `WithHeader`, `WithHTTPClient` | – |
| `c.CreateSandbox(ctx, CreateSandboxRequest{...})` → `*Sandbox` | `POST /v1/sandboxes` |
| `c.ListSandboxes(ctx)` → `[]SandboxInfo` | `GET /v1/sandboxes` |
| `c.GetSandbox(ctx, id)` → `*Sandbox` | `GET /v1/vms/{id}` |
| `c.HostConfidential(ctx)`, `c.Health(ctx)`, `c.OpenAPI(ctx)` | `GET /v1/host/confidential`, `/healthz`, `/v1/openapi.json` |
| `sb.Run(ctx, cmd, WithExecTimeout(d))` / `sb.RunArgs(ctx, argv)` → `*ExecResult{ExitCode, Stdout, Stderr}` | `POST …/process` |
| `sb.WriteFile(ctx, path, data, WithMode(m))` | `POST …/fs/write` |
| `sb.ReadFile(ctx, path)` → `[]byte`; `sb.ReadFileInfo` → `*FileContent{Data, Mode}` | `POST …/fs/read` |
| `sb.Snapshot(ctx, path)` | `POST …/snapshot` |
| `sb.Baseline(ctx, paths)` → `*BaselineSummary`; `sb.Changes(ctx, paths)` → `*ChangeSet` | `POST …/baseline`, `POST …/changes` (see [docs/sandbox-changes.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/sandbox-changes.md)) |
| `sb.HTTP(ctx, HTTPRequest{Port, Method, Path, Body, Header, Query, Timeout})` → `*HTTPResponse` | `ANY …/http/{port}/{path}`; `Port: 0` uses `ANY /sandbox/{id}/{path}` |
| `sb.Refresh(ctx)`, `sb.Delete(ctx)` | `GET` / `DELETE /v1/vms/{id}` |

Request and response shapes come from `crates/fluxvm-api/src/lib.rs` and
`crates/fluxvm-scheduler/src/sandbox.rs`. Unset `CreateSandboxRequest` fields
are omitted so the server's defaults apply.

## Following a session live

`session.Events(ctx, since)` returns the ledger and VM events so far. `session.WatchEvents(ctx, fluxvm.WatchOptions{}, fn)`
follows `GET …/events/stream`: it replays the history, then calls `fn` with each `ledger` or `vm` event, reconnecting
with `Last-Event-ID` when the connection drops (no ledger entry repeated or missed). A final `error` event is passed to
`fn` and the call returns nil; it returns `ctx`'s error when `ctx` ends.

```go
err := session.WatchEvents(ctx, fluxvm.WatchOptions{}, func(e fluxvm.SessionStreamEvent) error {
	fmt.Println(e.Type, string(e.Data))
	return nil
})
```

## Errors

A non-success answer is an `*APIError` (`Status`, `Message`, raw `Body`,
`RetryAfter` for 429). Newer servers also send a stable `code` (`NOT_FOUND`, `CONFLICT`, ...; see
[docs/api.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/api.md#errors)) in `APIError.Code`. It also matches sentinels with `errors.Is`:

| Sentinel | Matches |
|---|---|
| `ErrAuth` | 401 and 403 |
| `ErrForbidden` | 403 (the token's role can't call this route; guest-reaching routes need `admin`) |
| `ErrNotFound` | 404 (also another tenant's sandbox, and `Changes` with no baseline) |
| `ErrRateLimited` | 429 |
| `ErrTimeout` | client timeout or context deadline (also matches `context.DeadlineExceeded`) |
| `ErrConnection` | could not reach the API |
| `ErrFileTooLarge` | `WriteFile` above 64 MiB, returned without a request |

A caller-cancelled context returns `context.Canceled`, not `ErrTimeout`.

```go
if _, err := sb.Changes(ctx, nil); errors.Is(err, fluxvm.ErrNotFound) {
    // no baseline yet: call sb.Baseline first
}
```

## Behaviour worth knowing

- **Delete.** There is no `DELETE /v1/sandboxes/{id}`; a sandbox is a VM
  record, so `Delete` uses `DELETE /v1/vms/{id}` (204) and `Refresh`/`GetSandbox`
  use `GET /v1/vms/{id}`. Unlike the Python SDK there is no context-manager;
  use `defer sb.Delete(ctx)`.
- **`Run`.** The server takes a shell string (`/bin/sh -c`); `RunArgs` quotes
  each argument like `shlex.join`. `WithExecTimeout` is the guest-side limit in
  whole seconds (server default 30). What a command that exceeds it looks
  like depends on the backend: a process (`procbox`) sandbox returns a
  non-zero `ExitCode`, while a VM guest agent answers with an error, which
  `Run` returns as an `*APIError` with `Status` 200. The HTTP call waits the limit plus 10 s,
  so a short client `WithTimeout` does not cut a long command off.
- **Files** travel base64 inside JSON; the guest agent's limit is 64 MiB.
- **`HTTP`** relays the guest's own status codes (a 4xx/5xx is a normal
  `*HTTPResponse`; call `RaiseForStatus` to turn it into an error) and never
  follows redirects. A 401/403 from the API itself is indistinguishable from a
  guest 401/403 here. The sandbox needs a routable guest IP (`network.mode=tap`
  with a netns).
- **`Snapshot(path)`** writes to a path on the *server* host.
- **`WithHTTPClient`** copies your `http.Client`; the copy never follows
  redirects and your original is left untouched.
- **`Changes`** reports changes only. To roll a sandbox back use snapshot and
  restore.

## Fleet (Mac cloud) client

`github.com/zyvorai/zyvor-fluxvm/go/fleet` talks to central's `/fleet/*` API (tenants, keys, leases, VMs, networks,
images, webhooks, billing, volumes, pools), and `go/fleet/fleettest` is a fake central for tests. See
[docs/fleet-sdk.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/fleet-sdk.md).

## Tests

```bash
cd go && go vet ./... && go test ./... -race
```

The tests run against an in-process `httptest` server that copies the real
handlers' status codes, auth rules and body shapes (a port of the Python SDK's
`tests/mock_server.py`). They do not exercise a live server; the `live` tests below do.

### Procbox, dry-run and live tests

`CreateSandboxRequest.Procbox` selects a rootless process sandbox (the server needs
`[sandbox.procbox] enabled = true`); `Sandbox.DryRun` runs a command on a throwaway
copy of its workspace (or, for a native flux-vm sandbox, between a snapshot and a restore) and returns the changes. The server answers an unknown VM on
`GET`/`DELETE /v1/vms/{id}` with `400 "VM not found"`, which `errors.Is(err, ErrNotFound)`
also matches. Live check: `FLUXVM_LIVE_URL=http://127.0.0.1:PORT go test -tags live -run Live ./...`.

## Licence

[Zyvor Production Licence v2.0](LICENSE) (`LicenseRef-Zyvor-Production-2.0`). It is not an open-source licence: 
the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md) allows 60 days
of evaluation and use on up to 3 nodes, production included, without an Order; beyond that a paid Order is
required.
