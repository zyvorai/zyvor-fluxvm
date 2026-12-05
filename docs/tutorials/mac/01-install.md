# 01 Install

**Goal:** a working `fluxctl` and a signed `vz` runner on your Mac.

## What is actually published

At the time of writing, `gh release list -R zyvorai/zyvor-fluxvm` showed two releases:

| Release | What is in it | Use it on a Mac? |
|---|---|---|
| [`mac-v0.1.0`](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.0) | `FluxVM-Mac-0.1.0.dmg` and its `.sha256` | Yes: [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm#fluxvm-for-mac), a separate, proprietary menu-bar app with a 30-day trial. It bundles engine 0.4.21 |
| `v0.4.26-rc.2` (pre-release) | Linux `x86_64` and `aarch64` tarballs and a Kubernetes manifest | No, Linux only |

There is **no prebuilt macOS engine package**, and the Homebrew formula was withdrawn after 0.4.21. The
[Homebrew page](../../install-macos.md) is kept for people who already installed that way. To follow this tutorial,
build from source.

> **Not run while writing this:** installing the DMG. This series covers the open engine and CLI only.

## Build from source

> **Not run while writing this:** the clone, `brew install` and `cargo build` steps below. They are the
> [README quickstart](../../../README.md#quickstart-on-a-mac); the later chapters used binaries already built from this
> code.

```bash
xcode-select --install                      # compiler for the Swift runner, and git
brew install hivex                          # linked by GuestKit
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit     # the directory name matters
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm
cargo build -p fluxctl -p fluxvm-usernet -p fluxvm-vz-switch -p fluxvm-agent
export PATH="$PWD/target/debug:$PATH"
fluxctl --version
```

| Package | You need it for |
|---|---|
| `fluxctl` | the CLI, the daemon (`fluxctl serve`), the MCP server. Building it also builds and signs the `vz` runner |
| `fluxvm-usernet` | guests with `apple.usernet` (chapters 05 and 06) |
| `fluxvm-vz-switch` | private networks between guests |
| `fluxvm-agent` | the fleet (chapter 13) |

The README builds only `fluxctl`. `fluxvm-usernet` is a separate binary that FluxVM looks for next to `fluxctl` (or at
`FLUXVM_USERNET`), so build it too.

On the binaries used here:

```console
$ fluxctl --version
fluxctl 0.4.21
```

## The signed runner

Every `vz` VM runs in its own helper process, `fluxvm-vz-runner`. macOS only lets it start VMs if it is signed with the
`com.apple.security.virtualization` entitlement. The build signs it ad hoc for you, and leaves it under
`target/debug/build/` (the exact subfolder differs between cargo versions). Check one yourself:

```bash
find target/debug/build -name fluxvm-vz-runner -type f
codesign -d --entitlements - <path-printed-above>
```

```console
Executable=/Users/you/zyvor-fluxvm/target/debug/build/fluxvm-apple/<hash>/out/fluxvm-vz-runner
[Dict]
	[Key] com.apple.security.virtualization
	[Value]
		[Bool] true
```

If you move or copy binaries somewhere else, keep the runner next to `fluxctl`, or point at it with
`FLUXVM_VZ_RUNNER=/path/to/fluxvm-vz-runner`. To sign a copy by hand, the build does this
(not run by hand while writing this):

```bash
codesign --force --sign - --entitlements crates/fluxvm-apple/runner/Entitlements.plist /path/to/fluxvm-vz-runner
```

Ad hoc signing is enough for everything in this series. Bridged networking and vmnet need a Developer ID signed build;
see [signing](../../macos-signing.md).

## Check the Mac

```bash
fluxctl vz doctor
```

```console
[  ok] apple silicon              arch aarch64
[  ok] macOS version              macOS 27.3
[  ok] vz runner                  /Users/you/.../fluxvm-vz-runner
[  ok] runner signature           codesign verifies
[  ok] Virtualization.framework   64 CPUs / 16 GiB max per VM
[  ok] Rosetta                    installed (x86_64 Linux binaries run in guests)
[warn] vmnet entitlement          runner lacks com.apple.vm.networking: vmnet networks and bridged NICs are unavailable (apple.usernet and NAT still work)
       fix: use apple.usernet, or the Developer ID bundle FluxVMRunner.app from a release package
[  ok] free disk                  71 GB free
[  ok] macOS guest limit          Apple allows at most 2 macOS VMs running per Mac; Linux guests are not limited by this
[warn] daemon                     not reachable (fine if you have not started it yet)
       fix: brew services start fluxvm, or `fluxctl service install` on a headless Mac

0 failed, 2 warnings, 10 checks
```

Both warnings are normal for a fresh source build. The `brew services` hint only applies to old Homebrew installs, and
the release package mentioned in the vmnet fix is not currently published.

## Start the daemon

Many commands work without a daemon: they act on the local state directory
(`~/Library/Application Support/FluxVM`). The REST API, Studio, stacks, sandboxes and agent sessions need one. In its
own terminal:

```bash
fluxctl serve                    # API on 127.0.0.1:7788; Ctrl-C stops it
```

```bash
curl http://127.0.0.1:7788/healthz        # {"ok":true}
fluxctl dashboard --no-open               # prints the Studio URL
```

With no `[[auth.tokens]]` configured, a daemon on loopback needs no token.

### A second, separate daemon

Already running FluxVM (for example from the app) and want to experiment without touching it? Give yours its own state
directory and port:

```bash
export FLUXVM_STATE_DIR="$HOME/fluxvm-lab" FLUXVM_LISTEN=127.0.0.1:7871
fluxctl serve
# other terminal, same two variables:
fluxctl --server http://127.0.0.1:7871 list
```

Two daemons must never share a state directory. If you put `state_dir` in a config file, set it there too (or pass
`--config`): at the time of writing, looking up a VM **by name** reads the config file's state directory.

> **Known bug.** With `--server`, VM names and ID prefixes are looked up in the **local** state directory instead of the
> remote daemon, so a command such as `fluxctl --server URL delete web` against another machine fails with
> `no VM with id, name, or id prefix "web"`. Use the full ID (from `fluxctl --server URL list`) for remote commands.

### Start at login

`fluxctl service install` writes a LaunchAgent for `fluxctl serve`; `fluxctl service status` and `uninstall` go with it.
**Not run while writing this** (nothing was installed on the test Mac).

## Optional: shell completion

```bash
fluxctl completions zsh > ~/.zfunc/_fluxctl      # add ~/.zfunc to fpath before compinit
```

(`fluxctl completions zsh` was run; installing it into a shell was not.)

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| `the Swift runner does not compile (the runner needs the macOS 27 SDK, Xcode 27)` | Update Xcode, or set `FLUXVM_SKIP_VZ_RUNNER=1` to build without VM support |
| `no Swift toolchain` warning | Install Xcode or the command line tools and rebuild |
| `the Apple runner fluxvm-vz-runner was not found` | Rebuild, or set `FLUXVM_VZ_RUNNER`. VMs recorded by an older build may point at a path that no longer exists |
| `fluxvm-usernet not found` | Build it (`cargo build -p fluxvm-usernet`) or set `FLUXVM_USERNET` |
| `Address already in use` from `serve` | Another daemon holds port 7788. Use `--listen` and a separate `--state-dir` |

Next: [02 Your first VM](02-first-vm.md)
