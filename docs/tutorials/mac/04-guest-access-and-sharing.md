# 04 Guest access and shared folders

**Goal:** get into a guest, share folders with it, and move files.

## SSH

Stock cloud images (Debian, Ubuntu and so on) are reached over SSH, with the key FluxVM injected:

```bash
fluxctl ssh dev                       # a shell
fluxctl ssh dev -- 'uptime -p'        # one command
fluxctl ssh dev -l root               # another user (not run while writing this)
```

If your current folder is inside a shared folder, `--cwd` starts the guest command at the matching guest path:

```console
$ cd ~/fluxvm-demo/src && fluxctl ssh dev --cwd pwd
/mnt/src
```

Put `--cwd` before the command.

## Shared folders

`-v HOST:GUEST` shares a Mac folder over virtiofs. Both sides see writes:

```console
$ fluxctl ssh dev -- 'cat /mnt/src/marker.txt; echo from-the-guest > /mnt/src/back.txt; mount | grep /mnt/src'
from-the-mac
fs0 on /mnt/src type virtiofs (rw,relatime)
$ cat ~/fluxvm-demo/src/back.txt
from-the-guest
```

Add `:ro` to share read-only. The host enforces it:

```console
$ fluxctl run -v ~/fluxvm-demo/src:/mnt/src:ro -- 'touch /mnt/src/nope; cat /mnt/src/marker.txt'
touch: cannot touch '/mnt/src/nope': Read-only file system
from-the-mac
```

In a spec:

```json
"shared_folders": [
  { "host_path": "/Users/you/fluxvm-demo/src", "guest_path": "/mnt/src", "read_only": false }
]
```

Shares are written into `/etc/fstab` through cloud-init, so they come back after stop and start. Only folders you share
exist in the guest.

## The guest agent: `exec`, `ping`, copy

A guest with the FluxVM agent (such as `agent-micro`, with `"agent": {"enabled": true}`) is reached over vsock, with no
network needed. With the `micro` VM from [chapter 02](02-first-vm.md#a-vm-from-a-json-spec):

```bash
fluxctl ping micro                    # {"ok":true}
fluxctl exec micro -- sh -c 'echo oops >&2; exit 3'; echo $?
```

```console
{
  "result": "exec",
  "exit_code": 3,
  "stdout": "",
  "stderr": "oops\n"
}
3
```

`exec` exits with the guest command's status: 124 for a timeout (`--timeout-seconds`), 128 plus the signal number if a
signal killed it, 1 if it never ran.

```bash
echo "hello from the Mac" > hello.txt
fluxctl copy-to micro hello.txt /root/hello.txt        # --mode 600 (octal) sets permissions
fluxctl copy-from micro /root/hello.txt back.txt
```

```console
{ "result": "file-written" }
{"ok":true,"bytes":19}
```

`fluxctl console micro` opens an interactive shell over the agent. **Not run while writing this** (it needs a terminal).

On a stock cloud image without the agent, use `scp`/`rsync` over the guest's address, or a shared folder.

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| A background process started over `fluxctl ssh` disappears or its port resets | Detach it fully: `nohup CMD >~/log 2>&1 </dev/null &` |
| Share is empty in the guest | Shares need cloud-init; check `mount` in the guest and that the host path exists |
| `exec` says it needs the agent | The image has none; use `ssh` |
| SSH hangs just after `start` or a restore | The guest is still booting or fetching its address; retry |

Guest self-control, vsock services and consoles: [Mac guide](../../macos.md#guest-self-control),
[guest operations](../../guest-ops.md).

Next: [05 Networking](05-networking.md)
