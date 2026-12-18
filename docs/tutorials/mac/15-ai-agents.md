# 15 AI agents: MCP, sandboxes and sessions

**Goal:** give an AI agent a disposable Linux VM, safely. Start the daemon first (`fluxctl serve`).

## MCP

`fluxctl mcp serve` speaks the Model Context Protocol over stdio. See what registering it would write:

```bash
fluxctl mcp install claude-code --allow-write --dry-run
```

```console
# /Users/you/.claude.json
{
  "mcpServers": {
    "fluxvm": {
      "command": "/Users/you/zyvor-fluxvm/target/debug/fluxctl",
      "args": [ "mcp", "serve", "--allow-write" ]
    }
  }
}
```

(If you pass `--config`, it is carried over into the entry.) Drop `--dry-run` to write it, then restart the client;
**writing a real client config was not done while writing this**. Other clients: `cursor`, `claude-desktop`, `codex`,
`vscode`, `windsurf`, `gemini`. `fluxctl mcp status` lists what is configured.

Without `--allow-write` the server offers read tools only. We drove it directly over stdio:

| | Result |
|---|---|
| `initialize` | `serverInfo` `{"name":"fluxvm","version":"0.4.21"}` |
| `tools/list` | 37 tools read-only, 85 with `--allow-write` |
| `sandbox_create` `{"offline": true, "ttl_seconds": 300}` | a running sandbox |
| `sandbox_exec` `{"vm": "<id>", "command": "uname -m; ip -brief addr; echo hello from the sandbox"}` | `aarch64`, only `lo`, `hello from the sandbox`, exit 0 |
| `vm_delete` | deleted |

Write tools can create, run commands in and delete VMs. Grant them deliberately. Reference: [MCP](../../mcp.md).

## Sandboxes over REST

A sandbox with no settings is a 2-vCPU, 2 GiB Debian 13 VM:

```bash
U=http://127.0.0.1:7788/v1/sandboxes
curl -X POST $U -H 'Content-Type: application/json' -d '{"ttl_seconds": 600}'       # note the "id"
curl -X POST $U/<id>/process -H 'Content-Type: application/json' \
  -d '{"command":"uname -m; echo hi > /tmp/work.txt; exit 3"}'
curl -X POST $U/<id>/fs/read -H 'Content-Type: application/json' -d '{"path":"/tmp/work.txt"}'
fluxctl delete <id>
```

```console
{"result":"exec","exit_code":3,"stdout":"aarch64\n","stderr":""}
{"result":"file-content","content_base64":"aGkK","mode":436}
```

There is no `DELETE /v1/sandboxes/<id>` (it answers 404). Delete it as a VM, or let the TTL do it.

`fluxctl sandbox create`, `process`, `fs-read` and `fs-write` act on the local state directory and are refused with
`--server`; they were not run successfully while writing this, so use REST or MCP.

### Warm pool

The daemon keeps spare snapshotted VMs (`[sandbox] warm_slots`, default 2 on a Mac). We set 1:

```toml
[sandbox]
warm_slots = 1
```

The first create cold-booted in about 5 s and filled the pool in the background. Once a slot was ready, the next
create took **0.9 s**.

```bash
fluxctl --server http://127.0.0.1:7788 sandbox density
```

```console
{ "warm_slots_configured": 1, "warm_slots_ready": 1, "warm_hits": 0, "warm_misses": 1,
  "login_session": "unlocked", "restore_blocked": null, ... }
```

Remember the memory: each running sandbox holds its VM's memory, and a refilling slot boots one more VM. On a 16 GB
Mac keep `warm_slots` small. Claims need an unlocked screen. See [agent density](../../agent-density.md).

Network: a default sandbox has open NAT access. Use `{"offline": true}` for none, or `{"allow_hosts": [...]}` for an
allow list (allow list **not run while writing this**). See [Mac sandboxes](../../macos-sandboxes.md).

## Speculate: try, review, then apply

Run a command in a throwaway copy, look at the file changes, and apply them only if you like them.

```bash
S="--server http://127.0.0.1:7788"
curl -X POST $U/<id>/process -H 'Content-Type: application/json' -d '{"command":"mkdir -p /tmp/proj; echo v1 > /tmp/proj/app.txt"}'
fluxctl $S sandbox speculate <id> --path /tmp/proj -- 'echo v2 > /tmp/proj/app.txt; echo new > /tmp/proj/extra.txt'
```

```console
{ "id": "<changeset>", "state": "pending", "exit_code": 0, "run_via": "snapshot",
  "changes": { "added": ["/tmp/proj/extra.txt"], "modified": ["/tmp/proj/app.txt"], "deleted": [] },
  "side_effects": { "egress": "unrestricted",
    "non_replayable": ["network egress was not blocked during speculation: external effects are unknown and are never replayed"] } }
```

The sandbox still said `v1`. Then:

```bash
fluxctl $S sandbox approve <id> <changeset>
fluxctl $S sandbox apply <id> <changeset>
```

After `apply`, the sandbox showed `v2` and `extra.txt`. `reject` drops a changeset (not run). Note the warning: anything
the command did over the network really happened.

## Agent sessions, rewind and fork

A session is a sandbox with a policy, a ledger and checkpoints.

```bash
fluxctl agent run demo --image /path/to/agent-micro-arm64.raw --policy offline --cpus 1 --memory-mb 1024
```

```console
{ "id": "<session>", "agent": "demo", "state": "running",
  "capabilities": { "snapshot": true, "fork": true, "pty": true, "memory_checkpoint": true, ... },
  "policy": { "preset": "offline", "offline": true } }
```

Turn on rewind (a checkpoint before every command), then break something. Commands run as an unprivileged user.

```bash
fluxctl agent rewind <session> on
fluxctl agent exec <session> -- sh -c 'echo v1 > /tmp/state'
fluxctl agent exec <session> -- sh -c 'echo v2 > /tmp/state'
fluxctl agent exec <session> -- sh -c 'touch /tmp/broken'
fluxctl agent rewind <session> bisect '! test -e /tmp/broken'
```

```console
{ "culprit": { "command": "'sh' '-c' 'touch /tmp/broken'", ... }, ... }
```

Undo the last action:

```bash
fluxctl agent rewind <session> undo --steps 1
fluxctl agent exec <session> -- sh -c 'cat /tmp/state; ls /tmp/broken'
```

```console
v2
ls: cannot access '/tmp/broken': No such file or directory
```

Checkpoint and fork (allowed because the session is offline):

```bash
fluxctl agent checkpoint <session> --tag before-fork
fluxctl agent fork <session> --count 1
fluxctl agent ls
fluxctl agent rm <child>
fluxctl agent rm <session>
```

`agent get` and `agent rm` also take the first characters (at least 4) of a session id; sessions have no names.

The fork took 1.2 s. Every restore, including rewind and fork, needs an unlocked screen.

Not run while writing this: `agent restore`, `promote`, `evaluate`, `rollout`, approvals, tokens, credential grants,
`shell`, `bg` jobs, previews, and `--host-gpu`. See the [sessions guide](../../agent-sessions-guide.md),
[agent platform](../../agent-platform/README.md), [host inference](../../host-inference.md) and the
[fork demo](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/agent-sandbox-demo/README.md).

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| Sandbox create refused under memory pressure | Free memory, lower `warm_slots`, or use smaller profiles |
| Fork refused for a session | It has a NAT card; use `--policy offline` or `--allow HOST` |
| `Permission denied` under `/root` | Session commands are not root |
| Client does not show the tools | Restart the client; check `fluxctl mcp status`. After moving binaries, reinstall the entry |

Next: [16 Doctor and troubleshooting](16-troubleshooting.md)
