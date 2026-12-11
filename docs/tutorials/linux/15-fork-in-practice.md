# 15. Fork in practice

**Goal:** turn one running VM into several, know what each copy shares with its parent, and know what to look at when a
fork fails. [Chapter 07](07-snapshots-backup-clone.md#fork-flux-vm-only) shows the command; this chapter is the checklist around it.
The mechanism is described in [fork-and-restore](../../fork-and-restore.md).

## What you need

- The `flux-vm` backend with the in-tree KVM engine: `fluxvm_engine = "kvm"` and a kernel in the config
  ([chapter 08](08-backends.md#flux-vm)).
- A parent VM that is Running (or Paused), on a local file-backed disk, with network `none`, `user`, or `tap` with
  `netns: true`. Forks of VMs with `direct` networking or extra NICs are refused.
- `count` between 1 and 32.

## Start

```bash
fluxctl vm fork <parent> --count 3 --prefix trial --identity best-effort
fluxctl list                       # trial-1 .. trial-3, label fluxvm.dev/forked-from=<parent id>
```

The parent keeps running. Fork is all or nothing: if one child fails, every child that call made is deleted and you get
an error.

## Pick an identity mode

A child resumes the parent's memory, so it starts with the parent's hostname, machine-id, SSH host keys and RNG state.
`--identity` says how hard to reset them:

| Mode | Use it for |
|---|---|
| `unique` (default) | Real copies. Needs the FluxVM guest agent in the image; if the agent is missing or cannot confirm a step, the whole fork fails. |
| `best-effort` | Try every reset and keep the child even if one fails (look for `vm.fork.identity-reset-failed` in the events). |
| `preserve` | Reset nothing: debugging and replay. |

If a default fork fails with an error about the guest agent, the image has no agent. Either build one in
(`scripts/build-guest-agent-static.sh`) or fork with `--identity best-effort` to try the engine first.

## Test

```bash
fluxctl vm fork <parent> --count 2 --prefix probe --identity best-effort
fluxctl list
fluxctl delete probe-1
fluxctl delete probe-2
```

With `netns` networking each child gets its own network namespace and tap; the child keeps the parent's MAC and IP,
which is why copies must never share a Layer-2 segment. After the deletes, check nothing was left behind:

```bash
ip netns list                      # no eph-* namespaces from deleted children
pgrep -af dnsmasq                  # no dnsmasq whose command line names a deleted VM's directory
```

Release 0.4.34 fixes two leaks found this way: a netns child's tap needed an explicit MAC, and a second network
prepare could leave the first `dnsmasq` running. On older builds, kill a stray `dnsmasq` only after reading its full
command line to confirm it belongs to a VM that no longer exists.

## Troubleshoot

| Symptom | Likely cause | What to do |
|---|---|---|
| Error about the guest agent not being enabled | `identity=unique` and the image has no agent. | Add the agent, or use `--identity best-effort`. |
| Fork refused for the backend | The VM is not on `flux-vm` with the KVM engine. | Check `fluxvm_engine = "kvm"` and the VM's `backend`. |
| Fork refused for the network | `direct` networking or extra NICs. | Use `none`, `user` or `tap` with `netns: true`. |
| Fork refused for the disk | Not a local file-backed disk. | Use `storage: default`. |
| `tap open ... errno 1` (EPERM) when a `flux-vm` VM starts | The `fluxvm-hypervisor` AppArmor profile had no `capability net_admin`, and the daemon runs the hypervisor confined by it. Fixed in the shipped profile (`deploy/apparmor/fluxvm`) after 0.4.34. | On a host that installed the profile earlier, add `capability net_admin,` to the `fluxvm-hypervisor` section of `/etc/apparmor.d/fluxvm` and run `sudo apparmor_parser -r /etc/apparmor.d/fluxvm`. |
| Kernel log: `apparmor="DENIED" ... profile="fluxvm-hypervisor" name="/proc/<pid>/cgroup"` during a fork | The hypervisor's tokio runtime reads its own cgroup to size its worker pool; the profile did not allow it. Harmless: the runtime falls back to the CPU affinity mask and the fork works. | Ignore it, or add the `owner @{PROC}/@{pid}/cgroup`, `mountinfo` and `/sys/fs/cgroup/**/cpu.max` read rules from `deploy/apparmor/fluxvm` and run `sudo apparmor_parser -r /etc/apparmor.d/fluxvm`. |
| `ip failed ... argument "vmbr0" is wrong: Device does not exist` | A tap in the host namespace (no `netns`) is attached to the bridge `vmbr0`, and the host has none. | Create the bridge (the Kairon install guide's `scripts/bootstrap-host.sh vmbr0` does; not tried here), or use `netns` networking. |
| Children leave `eph-*` namespaces or `dnsmasq` behind | Older than 0.4.34. | Upgrade; clean up by hand as above. |

`fluxctl doctor` and the support bundle in [chapter 14](14-troubleshooting-cleanup.md#support-bundle) cover everything
else.

## How this chapter was checked

The flags, preconditions and identity modes are from `fork-and-restore.md` and `fluxctl vm fork --help`.

Checked live on the demo host (Ubuntu 26.04, kernel 7.0.0-48, AppArmor enforcing), 2026-12-11, with the released 0.4.34
`fluxctl` and `fluxvm-hypervisor`, `fluxvm_engine = "kvm"` and the Firecracker CI kernel 5.10.225:

- An Ubuntu 24.04 `flux-vm` machine with a `netns` tap reached Running through Kairon. Its console log shows the tap
  coming up and the guest booting, and the hypervisor process ran under `fluxvm-hypervisor (enforce)`.
- A probe that opens a tap (`TUNSETIFF`) under that profile failed with `EPERM` before `capability net_admin,` was added
  and succeeded after. With the line removed again, the same machine went to `Error`; the exact error text was not
  captured on that run.
- A fork on 0.4.34 (`fluxctl vm fork <id> --count 2 --prefix fk --identity best-effort`, parent on a `netns` tap): both
  children ran under `fluxvm-hypervisor (enforce)`, each in its own `eph-*` namespace with its own tap and its own
  `dnsmasq` (one more `dnsmasq` per child, no duplicates). The children kept the parent's MAC, as designed. The
  identity reset was logged as failed for both, because the image has no vsock agent (`best-effort` keeps the child).
  After `fluxctl delete` of the children and deletion of the parent, no `eph-*` namespace, tap or `dnsmasq` of ours was
  left. This is the check for the leaks in [the section above](#test), run live.
- A machine with a plain host tap (no `netns`) failed with the missing `vmbr0` bridge, as in the table.

Not checked: the default `identity=unique` (it needs an image with the vsock guest agent), why the same profile worked
before the host reboot of 2026-12-10, and anything on aarch64. One AppArmor denial was logged during the fork, a read of
`/proc/<pid>/cgroup` by the hypervisor; the fork still succeeded.
