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
| `tap open ... errno 1` (EPERM) when a `flux-vm` VM starts, seen once after a host reboot | Not diagnosed. An AppArmor denial of an earlier step (`cp`) was fixed on that host by reloading the on-disk profiles, but the tap error stayed. | Look at `journalctl -k \| grep -i apparmor` and `sudo aa-status` for denials naming `fluxvm`, check that `/dev/net/tun` exists and that the daemon runs with the capability to open it, and send the support bundle ([chapter 14](14-troubleshooting-cleanup.md#support-bundle)). |
| Children leave `eph-*` namespaces or `dnsmasq` behind | Older than 0.4.34. | Upgrade; clean up by hand as above. |

`fluxctl doctor` and the support bundle in [chapter 14](14-troubleshooting-cleanup.md#support-bundle) cover everything
else.

## How this chapter was checked

The flags, preconditions and identity modes are from `fork-and-restore.md` and `fluxctl vm fork --help`. The fork,
delete and leak checks were run on the demo host with the in-tree KVM engine on 0.4.32 plus the fixes that became
0.4.34. The `tap open ... errno 1` row is an observation from one host after a reboot, not a diagnosed bug; its
"what to do" column lists places to look, not a fix.
