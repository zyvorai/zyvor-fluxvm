# 09 macOS guests

**Goal:** understand how to run macOS inside macOS with FluxVM.

> **Mostly not run while writing this.** No macOS guest was installed or booted (it needs a 26 GB restore image and
> 55 GB or more of free disk). Only `fluxctl mac doctor`, `mac images`, `mac ps` and `macos-pool status` were run.
> The steps below come from `--help` and the [Mac guide](../../macos.md#macos-guests), which records what was verified
> on real hardware.

## Rules and requirements

- Apple allows **two running macOS VMs per Mac**. Linux guests do not count.
- Keep about 55 GB free for the first install.
- Apple's licence limits where macOS images may be stored; use a private registry.

## Check first

```bash
fluxctl mac doctor
```

```console
[  ok] apple silicon              arch aarch64
[  ok] macOS version              macOS 27.3
[  ok] store location             /Users/you/.fluxvm/mac-images (default; set FLUXVM_MAC_STORE to move it)
[warn] free disk                  70 GiB free on the store volume; a few templates and instances will not fit
[  ok] store filesystem           APFS (clones are instant)
[  ok] login session              a user is logged in and the screen is unlocked
[warn] daemon                     no daemon address configured (run, ps, build and exec need one; image commands do not)
       fix: pass --server http://127.0.0.1:7788 (and --server-token), or `fluxctl context add`; ...
[  ok] ssh key                    ~/.ssh/fluxvm_ed25519 (the matching public key must be in the guest's authorized_keys)
[warn] FileVault (host)           FileVault is on: auto-login is unavailable, ...

0 failed, 3 warnings, 10 checks
```

`fluxctl mac` instance commands need a daemon named explicitly:

```bash
fluxctl --server http://127.0.0.1:7788 mac ps -a
```

```console
NAME                  IMAGE                     STATUS     HEALTH     IP               PORTS           CREATED
0 of 2 macOS VMs running from this list (other macOS VMs on the host count toward the limit too)
```

A context saves typing: `fluxctl context add local-mac --server http://127.0.0.1:7788` then
`fluxctl context use local-mac`.

## Install (not run)

```bash
fluxctl vz ipsw                      # which restore image Apple offers and whether it is cached
fluxctl create --name mac --image macos --guest macos --install
```

`--image macos` downloads the newest supported restore image (about 25 GB) and installs it; the request returns only
after the install. A local `.ipsw` path works too. The guest stops at Setup Assistant unless host and guest are macOS 27
and you use the `--provision-*` flags (`--provision-full-name`, `--provision-username`, `--provision-password-file`,
`--provision-auto-login`, `--provision-remote-login`). Add `--window` to see the screen.

## Make a template (not run)

In the guest: create a user, enable Remote Login, add your SSH key, **turn FileVault off** (otherwise clones refuse key
login until someone types the password), and shut down. See [first-boot keys](../../macos.md#first-boot-keys).

## Docker-style workflow (not run)

```bash
fluxctl mac import /path/to/template-dir base:latest     # needs disk.raw, hardware.bin, auxiliary.bin
fluxctl mac images
fluxctl --server http://127.0.0.1:7788 mac run --name job1 base:latest -- sw_vers
fluxctl --server http://127.0.0.1:7788 mac exec -it job1
fluxctl --server http://127.0.0.1:7788 mac rm job1
```

Also available: `mac build` (a Macfile), `pull`/`push`/`sign`/`verify`, `compose`, `checkpoint`, `fork` (from a stopped
instance, cold boots), `runner` for GitHub Actions. Reference: [macOS images](../../macos-containers.md),
[Mac runners](../../mac-runner.md). `fluxctl mac quickstart` is a guided setup and `fluxctl mac cheatsheet` lists the
common commands.

## Warm macOS pool (not run)

A macOS guest cannot be forked. Instead, up to two prepared guests are saved and reused:
`fluxctl macos-pool enroll <id>`, `checkout`, `return`. `status` was run:

```console
{
  "login_session": "unlocked",
  "restore_possible": true,
  "slots": { "enrolled": 0, "idle": 0, "leased": 0, "max": 2 }
}
```

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| A third macOS VM is refused | Apple's limit of two |
| `Permission denied (publickey…)` on a new clone | FileVault is on in the template |
| First boot of a clone is very slow | Normal on slow external disks; retry SSH |
| `this `fluxctl mac` command needs the daemon` (older builds: `mac run/ps/rm/exec need the daemon`, whatever the command) | Pass the `--server` the message names, or select a context |

Next: [10 Stacks and containers](10-stacks-and-containers.md)
