# 07 Suspend and restore

**Goal:** put a VM aside and bring it back, and understand the one rule that catches everyone.

## Which "suspend" do you want?

| Goal | Do this | Memory freed? |
|---|---|---|
| stop it using CPU for a moment | `fluxctl pause`, `resume` | no |
| put it away and continue later where you left off | `snapshot`, `stop`, later restore ([06](06-snapshots-clone-fork.md#snapshot-and-restore)) | yes |
| just shut it down | `stop`, `start` | yes (a normal boot next time) |
| idle sandboxes that save themselves | the sandbox idle settings (below) | yes |

There is no single "suspend" verb for `vz` VMs. `fluxctl hibernate` is for QEMU VMs on Linux ([hibernation](../../hibernation.md)).

Take a fresh snapshot right before stopping:

```bash
fluxctl snapshot dev --tag suspend
fluxctl stop dev
# later
fluxctl start-from-snapshot dev --tag suspend
```

(The commands were run with tag `s1` in chapter 06.)

## The unlocked-screen rule

macOS encrypts saved VM state with a key that is unavailable while the screen is locked. So **saving works locked,
restoring does not.** This affects snapshot restore, warm `fluxctl run`, the warm sandbox pool, fork, branch start,
speculate, rewind and the macOS pool. Where FluxVM can, it falls back to a cold boot.

Check the Mac:

```bash
fluxctl mac host headless-check
```

With the screen locked:

```console
[  ok] console session            <you> is logged in
[FAIL] screen lock                the session's screen is locked: Virtualization.framework restores saved state only in an unlocked session
       fix: unlock it (Screen Sharing), then System Settings > Lock Screen: 'Require password after screen saver begins or display is turned off' = Never; set the screen saver and display-off timers to Never
[warn] automatic login            off, and FileVault is on: macOS does not offer automatic login with FileVault, ...
[  ok] idle sleep                 system sleep is set to never
[  ok] display                    a display is online
[warn] automatic macOS updates    on: macOS can download, install and reboot into a new build on its own; saved VM state does not survive a macOS update ...

1 failed, 3 warnings, 7 checks
```

The suggested fixes lower your Mac's security. They make sense on a dedicated, physically safe build machine, not on a
laptop. FluxVM never changes these settings for you. `fluxctl macos-pool status` also reports the session state:

```console
{
  "login_session": "unlocked",
  "restore_possible": true,
  ...
}
```

For a long job on an attended Mac, `caffeinate -dimsu` in a spare terminal keeps the display and system awake. It does
not unlock anything.

## Self-suspending sandboxes

**Not run while writing this.** The daemon can balloon, pause and then hibernate idle sandboxes:

```toml
[sandbox]
idle_balloon_secs = 60
autopause_idle_secs = 180
hibernate_idle_secs = 900
```

A hibernated sandbox shows as `stopped` with the label `fluxvm.hibernated` and returns on the next request. If the
restore fails, it cold-boots and loses what was in memory. See [agent density](../../agent-density.md#idle-sandboxes).

## Surviving reboots

A VM does not restart by itself unless asked: `fluxctl enable NAME` marks it to start with `fluxctl serve`
(**not run while writing this**). Saved memory does not survive a macOS update.

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| Restore refused, "session is locked" | Unlock and retry. The snapshot is kept |
| The check is wrong on your Mac | `FLUXVM_SKIP_SESSION_CHECK=1` on the daemon skips it (not run while writing this) |
| Restore fails after a macOS update | Take new snapshots; start the VM normally |
| Two guests briefly share an address after a restore | FluxVM re-plugs the card so the guest asks again; see [details](../../macos.md#which-guest-the-daemon-talks-to) |

Next: [08 Linux distros and images](08-linux-images.md)
