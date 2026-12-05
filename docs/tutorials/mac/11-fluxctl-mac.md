# 11 `fluxctl mac` features

**Goal:** use named volumes, backups, schedules and supervision. Volumes and backups of volumes need no macOS image, so
you can try them right away.

## Named volumes

A volume is a folder on your Mac that outlives instances and can be shared into guests with `-v NAME:/path`.

```bash
fluxctl mac volume create build-cache
fluxctl mac volume ls
fluxctl --server http://127.0.0.1:7788 mac volume inspect build-cache
```

```console
NAME                                SIZE  IN USE BY
build-cache                          0 B  -

[ { "name": "build-cache",
    "mountpoint": "/Users/you/.fluxvm/mac-volumes/build-cache/data",
    "used_by": [] } ]
```

## Back up and restore

```bash
echo "cached data" > ~/.fluxvm/mac-volumes/build-cache/data/file.txt
fluxctl mac backup create --volume build-cache --note tutorial
fluxctl mac backup ls
fluxctl mac backup verify --all
```

```console
backed up volume build-cache as volume-build-cache-20261205-203419
  165 B on disk (from 4.0 KiB), sha256 6f9086be31a5cbe8
  held:
    - every file in the volume's data folder, with permissions and symlinks
    - the volume's labels
  NOT in it:
    - FluxVM secret values (`fluxctl mac secret`, `-e` environment values): they are never read into a backup
    - registry logins (`fluxctl mac login`)
    - extended attributes and ACLs of the files (files, permissions and symlinks are kept)

volume-build-cache-<date>: ok (sha256 matches, 1 entries, 0 B unpacked)
```

Restore under a new name (or `--replace` to overwrite):

```bash
fluxctl --server http://127.0.0.1:7788 mac backup restore volume-build-cache-<date> --as build-cache-copy
cat ~/.fluxvm/mac-volumes/build-cache-copy/data/file.txt
```

```console
restored volume build-cache-copy from volume-build-cache-20261205-203419. Mount it with -v build-cache-copy:/path
cached data
```

Automatic backups:

```bash
fluxctl --server http://127.0.0.1:7788 mac backup schedule build-cache --volume --every 24h
fluxctl --server http://127.0.0.1:7788 mac backup run-due
```

```console
volume build-cache will be backed up every 1d, keeping the newest 7.
The daemon takes what is due each minute (a running instance is skipped until the next interval); without a daemon run `fluxctl mac backup run-due` from cron.
nothing is due
```

Turn it off with `--off` (not run). Backups live in `~/.fluxvm/mac-backups` (`FLUXVM_MAC_BACKUPS` moves them). Backing
up a **stopped macOS instance** works the same way without `--volume` (**not run while writing this**).

### Backing up a Linux `vz` VM

`fluxctl backup dev --name dev-first` exports the root disk to qcow2 and needs `qemu-img`:

```console
Error: POST /v1/vms/<id>/backup: 400 Bad Request: running qemu-img: No such file or directory (os error 2)
```

Install it with `brew install qemu`. A successful `vz` backup and `restore-backup` were **not run while writing this**.
See [backup verification](../../backup-verify.md).

## Schedules

Run a macOS image on a cron expression. Adding one disabled is harmless:

```bash
fluxctl mac schedule add nightly "0 3 * * *" base:latest --ttl 30m --disabled -- sw_vers
fluxctl mac schedule ls
```

```console
added nightly: next run - (disabled)
schedules fire while `fluxctl mac schedule tick --loop` runs: `fluxctl mac schedule install` does that at login
NAME               CRON             IMAGE              NEXT             STATE    LAST
nightly            0 3 * * *        base:latest        -                off      never
```

`enable`, `run-now`, `tick`, `install` (a LaunchAgent) and `rm` were **not run** (running needs a macOS image).

## Supervise

The daemon never restarts a macOS VM by itself. `mac supervise` enforces `--restart` policies, health checks and TTLs.

```bash
fluxctl --server http://127.0.0.1:7788 mac supervise --once --dry-run    # prints nothing when nothing needs doing
```

With no instances this printed nothing and exited 0. `--install` makes it a LaunchAgent (`--status`, `--uninstall`);
**not run while writing this**.

## The Mac as an always-on host

```bash
fluxctl mac host headless-check       # see chapter 07 for its output
fluxctl mac host --help               # status, keepawake, tune, rosetta
```

`keepawake` and `tune --apply` change your Mac and were **not run**. See [the Mac as a host](../../macos-host.md),
[Mac integrations](../../mac-integrations.md) and `fluxctl mac cheatsheet`.

To see every FluxVM background service in one place:

```console
$ fluxctl agents list
No FluxVM background services are installed on this Mac.
```

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| "need the daemon: pass --server (or select a context)" | Some `mac` commands require an explicit address |
| Backup note: "could not check whether a running instance is writing" | Stop the instance, or run with a daemon |
| A schedule never fires | Nothing is running `tick --loop` |

Next: [12 Kubernetes](12-kubernetes.md)
