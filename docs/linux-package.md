# The Linux package

> **Current release:** [v0.4.36](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/v0.4.36). Or [build from source](install.md#alternatives-source).

A release builds one tarball per architecture, `fluxvm-<version>-linux-<x86_64|aarch64>.tar.gz` with a `.sha256`, in the
ubuntu:22.04 build container (`.github/workflows/release-linux.yml`). Nothing is compiled on a node: the same files are
installed everywhere, by `scripts/install.sh` ([install.md](install.md)), by hand (below), or by the pull installer
`fluxvm-bootstrap`, which defaults to tarball mode ([fleet-install.md](fleet-install.md)).

> **Releases are tarball-only.** No `.deb` or `.rpm` is built or attached.

## What a release attaches

| Asset | Built by |
|---|---|
| `fluxvm-<version>-linux-x86_64.tar.gz`, `fluxvm-<version>-linux-aarch64.tar.gz`, each with a `.sha256` | `release-linux.yml` (the aarch64 build is a cross build and marked experimental) |
| `fluxvm-k8s-<version>.yaml` and its `.sha256`, the Kubernetes manifest with the image digest pinned | `publish-image.yml` ([container-image.md](container-image.md)) |

No macOS asset is published (`release-macos.yml` is a manual build only).

## How a release becomes a tarball

![From version bump to installable tarballs](assets/kube/release-pipeline.svg)

A version-bump PR (every crate, `Cargo.lock`, the changelog) is merged, then the tag is pushed. The tag starts `release-linux.yml`, which
runs these jobs. First, `test` (`cargo build`, `cargo test --workspace` and the MicroVM gates on the tagged tree; the tag
must match the `fluxctl` crate version, apart from a pre-release suffix) and `script-tests` (installer, package manifest,
vendor lock and pull installer tests). Nothing is packaged if either fails. Then:

All jobs run on GitHub-hosted runners.

1. **plan**: the architecture matrix. x86_64 is built natively; aarch64 is cross-built on x86_64 and marked experimental, so a failed
   aarch64 build does not stop the x86_64 tarball or the release, and a green run is not proof the aarch64 tarball exists.
2. **package** (in `ubuntu:22.04`): reads the guestkit tag from `packaging/guestkit.ref`, checks guestkit out at it and runs
   `scripts/check-guestkit-pin.sh` (see [Releasing](#releasing-the-guestkit-pin)), builds with `scripts/package-linux.sh`, then runs
   the glibc floor gate (`scripts/check-glibc-floor.sh <dir> 2.35`). A second, informational probe (`continue-on-error`) checks
   whether the binaries would also run on glibc 2.34 (EL9).
3. **verify**: unpacks the tarball in a clean `ubuntu:22.04` container (the aarch64 one under qemu), checks that `fluxctl`,
   `fluxvm-hypervisor` and `fluxvm-agent` have no missing libraries and that `fluxctl --version` runs, then attaches the tarball and
   its `.sha256` to the release (created as a draft if it does not exist, so nothing is published until someone publishes it).
4. **publish**: writes the SBOM, attests build provenance for the tarballs and, when the `FLUXVM_RELEASE_KEY` secret is set,
   signs a release manifest and channel file for the pull installer (default channel `canary` at 100 %). With the `MIRROR_S3_URI`
   variable it syncs the mirror, channel files last.

5. **image** (tag pushes only): calls `publish-image.yml`, which builds and pushes the container image from the attached
   tarballs and attaches the digest-pinned Kubernetes manifest ([container-image.md](container-image.md)).

Then publish the draft release by hand. A tag with a hyphen (`v0.5.0-rc.1`) is created as a pre-release and `install.sh`
does not pick it up as "latest". Leave "Set as the latest release" on for an engine release, and turn it off for any
`mac-v*` release (`gh release create ... --latest=false`): `releases/latest` is what `install.sh` and `fluxctl upgrade`
follow. A "current release" docs PR follows.

### Dry run (nothing is published)

A pull request that touches the release path (the `pull_request.paths` list in `release-linux.yml`: the workflow, the packaging
scripts and files, `Dockerfile`, `deploy/k8s/`, the Cargo manifests) runs `test`, `script-tests`, `package`, `verify` and `dry-run`.
So does a manual run without a tag: `gh workflow run release-linux.yml --ref <branch>`. `dry-run` (x86_64) builds the container
image from the packaged tarball without pushing it, renders the Kubernetes manifest with a placeholder digest, and writes and
verifies the SBOM and the signed pull-installer manifest with a throwaway key. It does **not** cover the release upload, build
provenance, the real signing key, the mirror sync, or the image push, signature and attestation in `publish-image.yml`.

If the Linux run cannot start, the same tarball can be built by hand from the tag in the same `ubuntu:22.04` container:
`scripts/package-linux.sh`, then `scripts/check-glibc-floor.sh <dir> 2.35`, then attach `target/package/*.tar.gz` and `*.sha256` with
`gh release upload`, and say in the release notes that it was built by hand.

## Installing

Per architecture, a release carries the tarball and its `.sha256`. Example on x86_64 (use `aarch64` on ARM):

```bash
V=0.4.36; B=https://github.com/zyvorai/zyvor-fluxvm/releases/download/v$V
curl -fsSLO $B/fluxvm-$V-linux-x86_64.tar.gz && curl -fsSLO $B/fluxvm-$V-linux-x86_64.tar.gz.sha256
sha256sum -c fluxvm-$V-linux-x86_64.tar.gz.sha256 && tar -xzf fluxvm-$V-linux-x86_64.tar.gz
cd fluxvm-$V-linux-x86_64 && sha256sum -c --quiet MANIFEST.sha256     # every unpacked file against the package's own hashes
```

Unpacking installs nothing. Either run `scripts/install.sh` (rootless, under `~/.local`; it prints the root steps for the service)
or place the files yourself. By hand, as root, from the unpacked directory:

```bash
sudo install -m 0755 bin/fluxctl /usr/local/bin/fluxctl            # the unit's ExecStart is /usr/local/bin/fluxctl
sudo ln -sfn fluxctl /usr/local/bin/fluxvm
sudo mkdir -p /usr/lib/fluxvm && sudo cp -r lib/bpf /usr/lib/fluxvm/   # the BPF objects the daemon loads by default
sudo install -m 0644 share/config.example.toml /etc/fluxvm.toml       # only if you have none; edit it first
sudo install -m 0644 share/systemd/fluxvm.service /etc/systemd/system/fluxvm.service
sudo systemctl daemon-reload && sudo systemctl enable --now fluxvm
```

The daemon looks for its eBPF objects in `/usr/lib/fluxvm/bpf` unless the config names others (`crates/fluxvm-core/src/config.rs`),
and the unit runs `/usr/local/bin/fluxctl`. Copy the other binaries you use from `bin/` the same way. This block was written from
the manifest and the unit, not run end to end on a fresh host. `scripts/install.sh --service` does the `fluxctl`, BPF object, config and unit steps
itself when it runs as root or with `sudo`, and prints them otherwise.

Needs glibc 2.35 or newer: Ubuntu 22.04+, Debian 12+, Fedora and RHEL-family 10. EL9 (glibc 2.34) is not supported; the glibc
gate in the release job is what enforces the floor. The aarch64 build is still labelled experimental in the workflow.

### Upgrading

- **`scripts/install.sh`** keeps every unpacked version under `~/.local/share/fluxvm/<version>` and repoints `current`; run it again for
  a newer version, or with `--version` to roll back ([install.md](install.md#upgrade-pin-roll-back-uninstall)). Without `--service` it does
  not write the service, so after an upgrade copy the new `bin/fluxctl` over `/usr/local/bin/fluxctl`, copy `lib/bpf/*.o` to
  `/usr/lib/fluxvm/bpf` and `systemctl restart fluxvm` yourself. With `--service` it copies the binary, unit and eBPF objects
  but does not restart a daemon that is already running.
- **`fluxvm-bootstrap`** (the pull installer; mirror, signatures and waves in [fleet-install.md](fleet-install.md)) defaults to
  `INSTALL_MODE=tarball`: it unpacks to `/opt/fluxvm/<version>`, flips `/opt/fluxvm/current`, links each `bin/*` into
  `/usr/local/bin`, copies `share/systemd/*.service` to `/etc/systemd/system`, links `lib/bpf` at `/usr/lib/fluxvm/bpf`, restarts
  `fluxvm.service` when it is enabled, waits for the new version to answer and rolls back by itself when it does not.
  `/etc/fluxvm.toml` and `/var/lib/fluxvm` are not touched. The unit uses `KillMode=process` and `RuntimeDirectoryPreserve=yes`, so a restart leaves running VMs and their control sockets alone.
- **A node installed from a `.deb` or `.rpm`** has binaries in `/usr/bin`, not `/usr/local/bin`, and `fluxvm-bootstrap` refuses
  `INSTALL_MODE=deb|rpm`. To move it, keep `/etc/fluxvm.toml` and `/var/lib/fluxvm`, remove the package (`apt-get remove fluxvm` /
  `dnf remove fluxvm` keep both), then install the tarball as above or run `fluxvm-bootstrap` with `INSTALL_MODE` unset. A
  package-to-tarball migration has not been tested on a real node.
- Not covered by any job: installing the tarball on a fresh host and starting the service.

## Building and checking

```bash
scripts/package-linux.sh --check-manifest       # validate packaging/files.txt against the repo (any OS, no build)
scripts/package-linux.sh --version X.Y.Z        # build, stage and tar (Linux; see the script header for requirements)
scripts/package-linux.sh --stage-only           # stop after staging: target/package/fluxvm-<ver>-linux-<arch>/
scripts/check-glibc-floor.sh target/package/fluxvm-X.Y.Z-linux-x86_64 2.35   # the compatibility gate
```

To add a file to the package, add a line to `packaging/files.txt`; `scripts/test-package-manifest.sh` and CI check the file.
A cross build (`--target aarch64-unknown-linux-gnu`) builds the BPF objects for arm64 with `FLUXVM_BPF_ARCH` and leaves
the completions out, because it cannot run the binaries it makes.

## Releasing: the guestkit pin

fluxvm builds against the sibling repo `zyvorai/guestkit` through a relative path (`crates/fluxvm-image` depends on
`../../../guestkit`, so the checkout must sit next to the fluxvm directory). Release builds check guestkit out at a fixed tag,
never its default branch, and three places must name the same version:

1. `packaging/guestkit.ref`: one tag, either a major tag such as `v1` or a full `vX.Y.Z`.
2. `Cargo.lock`: the `guestkit` package's `version` (a full tag must equal it; a major tag must match its major number).
3. Every `.github/workflows/*.yml` step that checks out `zyvorai/guestkit` has `ref:` set to that tag (the workflows
   carry the comment `# packaging/guestkit.ref; checked by scripts/check-guestkit-pin.sh`). `release-linux.yml` reads the ref file
   instead of repeating the tag, and the checker accepts that form.

`scripts/check-guestkit-pin.sh [FLUXVM_DIR] [GUESTKIT_DIR]` checks, in order:

- `packaging/guestkit.ref` holds one tag that agrees with `Cargo.lock`'s guestkit version as above, else it fails ("bump both together").
- With `GUESTKIT_DIR`: that checkout is at the pinned tag. `actions/checkout` at a tag can leave a detached HEAD without the tag
  itself, so the script also accepts a HEAD that the remote's tag points at.
- With `GUESTKIT_DIR`: **Cargo.lock drift.** The version strings can agree while the lock is still stale for guestkit's own
  dependencies, and then every `--locked` cargo command fails.
  The script now runs `cargo metadata --locked --format-version 1` in `FLUXVM_DIR` and fails when it cannot resolve. It needs `cargo` on
  `PATH` (without it this step is skipped silently) and the guestkit checkout at the relative path above. Set
  `CHECK_GUESTKIT_PIN_SKIP_CARGO=1` to skip it (what `scripts/test-check-guestkit-pin.sh` does, because its fixtures are not a real
  workspace).
- Every workflow that checks guestkit out pins that ref (the count of `repository: zyvorai/guestkit` lines must equal the count of pinned
  `ref:` lines in each file).

Where it runs: `devops-gates.yml` runs `scripts/check-guestkit-pin.sh .` (the version and workflow checks only: no guestkit directory is
given, so no cargo step) and the checker's own tests; `release-linux.yml` runs it with the guestkit checkout before building (the cargo
step included); `cargo-update.yml` runs it after `cargo update`. Run it yourself before merging, with the checkout, to include the lock check:

```bash
scripts/check-guestkit-pin.sh .                    # version and workflow checks only
scripts/check-guestkit-pin.sh . ../guestkit        # plus the checkout tag and the Cargo.lock drift check
```

To bump guestkit, in one PR: edit `packaging/guestkit.ref`, refresh `Cargo.lock` (`cargo metadata`, without `--locked`; not `cargo update`,
which moves every dependency) and change every workflow `ref:`; run the checker with the checkout before merging.

Before tagging, check that the pin check passes on the release commit. After the Linux run, check that the release carries the
tarball and `.sha256` for **both** architectures (the aarch64 build is experimental and can fail without failing the run).
