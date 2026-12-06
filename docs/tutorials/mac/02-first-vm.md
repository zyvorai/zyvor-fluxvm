# 02 Your first VM

**Goal:** boot a Linux VM with one command, keep one, and describe one as a JSON spec.

## `fluxctl run`: a throwaway VM

```bash
fluxctl run                       # Debian 13 and a shell; the VM is gone when you leave
fluxctl run -- uname -m           # one command, then done
```

The first time, FluxVM downloads the image (about 300 MB for `debian-13`), boots once and saves a **warm snapshot** so
later runs can start from it. (The download was not run while writing this; the image was already cached.)

```console
$ fluxctl run -- 'uname -m; echo local-mode'
first run for this setup: booting once to build the warm snapshot warm-48aabb69bf (later runs start in about a second)…
waiting for ssh on 192.168.64.5…
aarch64
local-mode
```

The second run restores the snapshot, and sees nothing the first run did:

```console
$ fluxctl run -- 'ls /var/tmp/leak 2>/dev/null || echo clean; touch /var/tmp/leak'
restoring warm-48aabb69bf…
waiting for ssh on 192.168.64.7…
clean
```

That warm run took about 6.5 s on the test Mac (debug build), against about 10 s for the cold first run.

Your command's exit status becomes `fluxctl`'s:

```bash
fluxctl run -- 'exit 7'; echo $?      # 7
```

If the screen is locked, the restore is refused and `run` boots a fresh VM instead. You still get your result:

```console
restoring warm-48aabb69bf…
warm restore failed (... restoring saved VM state needs an unlocked login session and this Mac's session is locked; unlock it (or enable automatic login) and retry, ...); booting a fresh VM instead
creating run-c28038 from debian-13…
waiting for ssh on 192.168.64.2…
hello
deleting run-c28038…
```

Useful flags (`fluxctl run --help`):

| Flag | Meaning |
|---|---|
| `[IMAGE]` | `debian-13` (default), `debian-12`, `ubuntu-24.04`, `ubuntu-26.04`, `fedora-44`, `centos-stream-10`, `almalinux-10`, `rocky-10`, `kali`, or a path |
| `--cpus`, `--memory-mib` | size (default 2 and 2048) |
| `-v HOST:GUEST[:ro]` | share a folder |
| `-p HOST:GUEST` | publish a TCP port on `127.0.0.1` |
| `-l USER` | guest user (default: your Mac user name) |
| `--keep`, `--name` | keep the VM afterwards |
| `--no-warm` | always cold-boot |

It uses your `~/.ssh/id_ed25519.pub`, `id_ecdsa.pub` or `id_rsa.pub` (the first found), or creates `~/.ssh/fluxvm_ed25519`.

## Keep a VM

```bash
mkdir -p ~/fluxvm-demo/src && echo from-the-mac > ~/fluxvm-demo/src/marker.txt
fluxctl run --keep --name dev -v ~/fluxvm-demo/src:/mnt/src -p 18080:8080 -- 'cat /mnt/src/marker.txt'
```

```console
creating dev from debian-13…
waiting for ssh on 192.168.64.2…
from-the-mac
kept dev (<id>); remove it with `fluxctl delete dev`
```

```bash
fluxctl -o table list
fluxctl ssh dev -- hostname
```

```console
ID     NAME             STATUS   BACKEND  IP
<id>   warm-48aabb69bf  stopped  vz       192.168.64.7
<id>   dev              running  vz       192.168.64.2
```

The `warm-…` entry is the stopped template behind fast starts. Delete it any time; it is rebuilt when needed.
Keep `dev` for the next few chapters.

## A VM from a JSON spec

Everything is a JSON spec underneath. This one boots the small `agent-micro` image, which contains the FluxVM guest
agent. FluxVM does not download that image for you; build it as described in [agent-micro](../../agent-micro.md) (not
run while writing this; an existing copy was used) and put its path in `image`. A built-in name such as `debian-13`
works too, but then there is no agent.

`micro.json`:

```json
{
  "name": "micro",
  "backend": "vz",
  "image": "/path/to/agent-micro-arm64.raw",
  "vcpus": 2,
  "memory_mib": 1024,
  "network": { "mode": "user" },
  "apple": { "usernet": {} },
  "agent": { "enabled": true }
}
```

Lint it before booting:

```bash
fluxctl vm-spec check micro.json
```

```console
micro.json: 0 errors, 0 warnings, 0 notes
```

It catches typos:

```console
warning vcpu  unknown key, ignored by the daemon (did you mean `vcpus`?)
        fix: rename it to `vcpus`
```

Built-in names such as `debian-13` and the names in your catalog (of `--config` / `FLUXVM_CONFIG`) are accepted as
images. Builds up to 0.4.26-rc.2 warn that they "do not exist on this machine"; that warning is wrong.

Create it, wait for the agent, run a command:

```bash
fluxctl create --spec micro.json
fluxctl wait micro --for agent
fluxctl exec micro -- uname -m
```

```console
{"id":"<id>","reached":"agent","status":"running"}
{
  "result": "exec",
  "exit_code": 0,
  "stdout": "aarch64\n",
  "stderr": ""
}
```

`create` prints the full VM record without the guest agent token. Builds up to 0.4.26-rc.2 print it under
`request.agent.token` (in `create`, `list` and `get`): redact it before pasting output from them anywhere.
When you are done: `fluxctl delete micro`.

Without a spec file, `fluxctl create --name web --image debian-13 --vcpus 2 --memory-mib 2048` builds a `vz` request
from flags (not run while writing this). With a built-in image it adds your user name and your first `~/.ssh` public key, so
`fluxctl ssh web` works; `--user`, `--ssh-key FILE` and `--hostname` change that. All fields: [API](../../api.md).

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| The first run seems stuck | It is downloading and booting. `fluxctl list`, then the VM's `console.log` under the state directory |
| `port forward 127.0.0.1:18080: Address already in use` | Another program or VM holds that port. macOS itself uses 5000 (AirPlay Receiver) |
| `exec` fails on a Debian cloud image | `exec` needs the guest agent. Use `fluxctl ssh` |
| Warm restore fails | Usually a locked screen; see [07](07-suspend-and-restore.md) |

Next: [03 Lifecycle](03-lifecycle.md)
