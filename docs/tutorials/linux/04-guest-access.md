# 04. Guest access

**Goal:** get a shell, files and network ports in and out of a VM.

| Way | Needs | Worked unprivileged with user NAT |
|---|---|---|
| `ssh`, `scp` | sshd in the guest, a loopback forward to port 22 | yes |
| `serial` | nothing (QEMU) | yes |
| `port-forward` | SSH | yes |
| shared folder | `virtiofsd` on the host | yes |
| `exec`, `console`, `ping`, `copy-to`, `copy-from` | guest agent over vsock | no, see below |

## SSH

```bash
fluxctl ssh tut-web -- -i $T/id "hostname; id; python3 --version"
```

```console
tut-web
uid=1000(zyvor) gid=1000(zyvor) groups=...
Python 3.12.3
```

`fluxctl` logs in as the user cloud-init created (override with `-l`) through the VM's loopback forward, without checking
the host key. Arguments after `--` go to the OpenSSH client; leave out the command for an interactive shell.

`fluxctl ssh` exits with the remote command's status (255 when `ssh` itself could not connect), so a script can branch on
it. Builds up to 0.4.26-rc.2 exit **1** for any failure (`Error: ssh exited with exit status: 7`): there, call `ssh`
directly.

Copy files with `scp`:

```bash
O="-i $T/id -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null"
echo hello > $T/up.txt
scp -P 47722 $O $T/up.txt zyvor@127.0.0.1:/tmp/up.txt
scp -P 47722 $O zyvor@127.0.0.1:/etc/os-release $T/os-release
```

Skipping host key checks is reasonable only for a loopback forward to your own VM.

## Serial console and logs

```bash
fluxctl serial tut-web              # shows "tut-web login:"; press Ctrl-] to detach
fluxctl logs tut-web --lines 50
fluxctl logs tut-web --follow
```

The serial console needs no guest network, so it is the tool for a guest that will not come up. The user created here has
a key but no password, so you can watch the console but not log in on it.

## Port forwarding

`port-forward` connects `127.0.0.1:HOST` on the host to the guest's own `127.0.0.1:GUEST`, over SSH, in the background.

It has no `-i` option. Load your key into an SSH agent first:

```bash
eval "$(ssh-agent -s)" && ssh-add $T/id
fluxctl ssh tut-web -- "echo hello from host > /tmp/index.html"
fluxctl ssh tut-web -- "sudo systemd-run --unit=tutweb python3 -m http.server 8000 -d /tmp"
fluxctl port-forward tut-web 47780:8000
curl http://127.0.0.1:47780/
```

```console
forwarding 127.0.0.1:47780 -> port 8000 of tut-web (ssh pid 123456); stop it with `fluxctl port-forward --stop tut-web 47780`
hello from host
```

The command also prints the forward as a JSON array.

```bash
fluxctl -o table port-forward --list            # columns: HOST VM GUEST USER ADDRESS PID RUNNING
fluxctl port-forward tut-web --stop             # stopped 127.0.0.1:47780 -> port 8000 of tut-web
```

Without the key in an agent you get:

```console
could not forward 127.0.0.1:47780 to port 8000 of VM tut-web: ssh ended (exit status: 255)
ssh said: zyvor@127.0.0.1: Permission denied (publickey).
```

For a port you always want, put it in the spec's `network.forwards`.

## Shared folders

Add `shared_folders` to a spec. With `cloud_init` set, the folder is mounted in the guest automatically.

```bash
mkdir -p $T/share && echo "shared from host" > $T/share/hello.txt
python3 - <<'PY'
import json, os
t = os.environ["T"]
d = json.load(open(f"{t}/vm.json"))
d["name"] = d["cloud_init"]["hostname"] = "tut-share"
d["network"]["forwards"][0]["host_port"] = 47726
d["shared_folders"] = [{"host_path": f"{t}/share", "guest_path": "/mnt/share"}]
json.dump(d, open(f"{t}/share.json", "w"), indent=2)
PY
fluxctl create --spec $T/share.json
fluxctl ssh tut-share -- -i $T/id "cloud-init status --wait; cat /mnt/share/hello.txt; echo from-guest > /mnt/share/back.txt"
cat $T/share/back.txt
fluxctl delete tut-share
```

Retry the `ssh` line until the guest is up. Then:

```console
status: done
shared from host
from-guest
```

The last line comes from `cat` on the host. Add `"read_only": true` to a share the guest should not change.

FluxVM finds `virtiofsd` on `PATH` or where distributions install it (`/usr/libexec/virtiofsd` on Ubuntu); set
`virtiofsd_binary` for any other place. Releases up to 0.4.26-rc.2 looked on `PATH` only, so on Ubuntu they need
`virtiofsd_binary = "/usr/libexec/virtiofsd"`, or the create fails:

```console
Error: spawning virtiofsd for shared_folders[0] (/home/you/fluxvm-tutorial/share)
Caused by:
    0: spawning virtiofsd
    1: No such file or directory (os error 2)
```

## The guest agent

`exec`, `console`, `ping`, `copy-to` and `copy-from` talk to `fluxvm-guest-agent` inside the VM over vsock, so they need
no guest network. The spec needs `"agent": {"enabled": true}` and the agent must be in the image.

Without it:

```console
$ fluxctl exec tut-web uname -r
Error: guest agent is not enabled for this VM
```

As an ordinary user, enabling it in the spec failed at create time, because FluxVM edits the guest disk, and left a
`failed` VM to delete:

```console
Error: provisioning VM disk: launching guestfs: I/O error: Permission denied (os error 13)
```

With a root daemon and an image that has the agent, the commands are:

```bash
fluxctl ping my-vm
fluxctl exec my-vm --timeout-seconds 30 -- uname -a    # JSON result; exits with the guest command's status
fluxctl console my-vm                                  # interactive shell over vsock
fluxctl copy-to my-vm ./local.conf /etc/app.conf --mode 600   # octal; builds up to 0.4.26-rc.2 read it as decimal
fluxctl copy-from my-vm /var/log/app.log ./app.log
```

**None of these agent commands were run successfully while writing this.** To build a static agent that works in images of
any distribution, use `scripts/build-guest-agent-static.sh` (a dynamically linked build needs a recent glibc in the
guest). The prebuilt package ships a static agent as `share/guest/fluxvm-guest-agent`. Reference:
[vsock agent](../../vsock-agent.md).

## What can go wrong

| You see | Cause and fix |
|---|---|
| `connect(vsock cid=3 port=17777): No such device` | the VM has no working agent (here: it failed to provision) |
| `Permission denied (publickey)` | wrong key or user; check `cloud_init` and `ssh-add -l` |
| `Connection reset by peer` just after create | the guest is still booting |

Next: [images, catalog and pools](05-images-catalog-pools.md).
