# 13. AI agents: MCP and sandboxes

**Goal:** let an assistant inspect your VMs safely, and give code a place to run.

## MCP

`fluxctl mcp serve` is a Model Context Protocol server on stdin/stdout. It talks to the daemon over REST, so the daemon
from [chapter 10](10-daemon-api-studio.md) must be running.

See what would change in a client's configuration, then install:

```bash
fluxctl --server http://127.0.0.1:47788 mcp install claude-code --dry-run
fluxctl mcp status
```

The dry run prints the file it would edit (`~/.claude.json`) and an entry that runs `fluxctl mcp serve` with
`FLUXVM_URL` and `FLUXVM_CONFIG` set. Other clients: `cursor`, `claude-desktop`, `codex`, `vscode`, `windsurf`, `gemini`.
**Writing a real client config, and driving it from an assistant, were not run while writing this.**

By default only **read** tools are offered. `--allow-write` adds tools that change state (VM power, exec, delete and
more); with it the test build listed 85 tools. `--with-token` stores your token in the client's config file in plain text.

You can test the server by hand:

```bash
printf '%s\n' \
 '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}' \
 '{"jsonrpc":"2.0","method":"notifications/initialized"}' \
 '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_vms","arguments":{}}}' \
 | fluxctl --server http://127.0.0.1:47788 mcp serve
```

The first reply identifies the server (`fluxvm`, protocol `2025-06-18`). `list_vms` returns
`{"vms":[{"id","name","status","backend","created_at","vcpus","memory_mib"}]}`. Among the read tools are `get_vm`,
`host_status`, `vm_logs`, `vm_network`, `vm_snapshot_list` and `backup_list`.

**Give an assistant a read-only token** (`FLUXVM_TOKEN`) unless it really must change things. Guest output, such as console
logs, is untrusted text that could try to steer a model. Details: [MCP](../../mcp.md).

## Sandboxes

A sandbox is a short-lived place to run commands. The `procbox` runtime used here is a confined **process on the host
kernel**, not a virtual machine. It is a much weaker boundary and is off by default. Do not use it for hostile code; use a
VM-backed sandbox for that.

Enable it and restart the daemon:

```bash
cat >> $T/fluxvm.toml <<EOF

[sandbox.procbox]
enabled = true
EOF
cat > $T/box.json <<EOF
{"name": "box1", "ttl_seconds": 3600,
 "procbox": {"timeout_seconds": 30, "max_memory_mib": 256, "net_ports": []}}
EOF
```

Create it with the **local** CLI (no `--server` and no context):

```bash
fluxctl sandbox create --spec $T/box.json
fluxctl sandbox list
fluxctl sandbox process box1 "echo hi > note.txt; cat note.txt"
```

```json
{"result":"exec","exit_code":0,"stdout":"hi\n",
 "stderr":"\n[procbox] not enforced: namespace isolation (writing the uid/gid map failed: Permission denied (os error 13) (AppArmor restricts unprivileged user namespaces: kernel.apparmor_restrict_unprivileged_userns=1))\n"}
```

**Read that `stderr`.** On this Ubuntu host, part of the confinement was not applied, and the command still ran. Check it
before trusting a sandbox. **Whether the sandbox actually blocks file or network access was not tested while writing
this.**

Move files:

```bash
echo "from host" > $T/up.txt
fluxctl sandbox fs-write box1 --path up.txt --local $T/up.txt       # {"result":"file-written"}
fluxctl sandbox fs-read box1 --path up.txt
# {"result":"file-content","content_base64":"ZnJvbSBob3N0Cg==","mode":420}
curl -s -H 'Content-Type: application/json' -d '{"command":"cat up.txt"}' \
  http://127.0.0.1:47788/v1/sandboxes/<id>/process                  # add a bearer token if auth is on
fluxctl delete box1
```

Which runtimes can this host offer?

```bash
fluxctl --server http://127.0.0.1:47788 sandbox runtimes
```

On the test host: containers unavailable (AppArmor), `vm_image` Mac only, `vm_plain` available. VM-backed and container
sandboxes (`sandbox run`) were **not run while writing this**. See [procbox backend](../../procbox-backend.md),
[OCI sandboxes](../../oci-sandboxes.md) and [Linux runtime](../../linux-runtime.md).

## Agent sessions

`fluxctl agent run` starts a managed coding-agent session in a sandbox VM, with policy, approvals, checkpoints and
promotion. Listing them needs an admin token (a read-only token gets 403):

```bash
fluxctl agent ls
```

**Running a session was not run while writing this**; it needs a guest image with the right tools. Follow the
[agent sessions guide](../../agent-sessions-guide.md).

## What can go wrong

| You see | Fix |
|---|---|
| `this sandbox command is not available with --server` | run `sandbox create`, `list` or `process` locally, or use the REST routes |
| `[procbox] not enforced: ...` | the host does not allow part of the confinement; use a VM sandbox |
| the MCP client sees no tools | check `fluxctl mcp status`, that the daemon is up, and the token |

Next: [troubleshooting and cleanup](14-troubleshooting-cleanup.md).
