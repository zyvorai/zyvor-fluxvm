# A microVM sandbox template from an existing disk

How to turn a cloud or qcow2 disk that already has your app installed (Node, a toolchain, a service) into a sandbox template
on the `flux-vm` backend (in-tree KVM, no QEMU). It reuses the scripts that build the stock [native
template](native-kvm-no-qemu.md) and only differs in the base disk. The guest agent
([vsock-agent.md](vsock-agent.md)) is what makes `exec` work without SSH; how sessions use it is in
[agent-micro.md](agent-micro.md) and [agent-sessions-guide.md](agent-sessions-guide.md).

**Status legend.** *Verified* means run on one lab host: Ubuntu, Firecracker 1.18, a FluxVM 0.4.34 build of `main` with
#1125 and #1126. *Unverified* means read from the scripts or code, not run. One host, one image: no wider claim.

A sandbox template is a directory `<templates_dir>/<name>/spec.json` (default `/var/lib/fluxvm/templates`, or
`<state_dir>/templates`; `[sandbox] templates_dir` in [config.example.toml](https://github.com/zyvorai/zyvor-fluxvm/blob/main/config.example.toml)). It is not the same
thing as `fluxctl vm-template save`, which stores a VM template for `vm-template create`.

## 1. Build the static guest agent

```bash
rustup target add x86_64-unknown-linux-musl
scripts/build-guest-agent-static.sh        # target/x86_64-unknown-linux-musl/release/fluxvm-guest-agent
```

*Verified:* the build host had no `rustup`, so the musl target was installed by hand:

1. Download `rust-std-<version>-x86_64-unknown-linux-musl.tar.xz` and its `.sha256` from `static.rust-lang.org/dist/`
   (use the version of the installed `rustc`), and check it with `sha256sum -c`.
2. Unpack it to a private sysroot: `~/sysroot-musl/lib/rustlib/x86_64-unknown-linux-musl`, and symlink the host target's
   rustlib directory next to it (`~/sysroot-musl/lib/rustlib/<host-triple>`), so the compiler still finds the host crates
   for build scripts.
3. Build with `RUSTFLAGS="--sysroot=$HOME/sysroot-musl" scripts/build-guest-agent-static.sh`.

The script checks that the result is static.

## 2. Put the agent into a copy of your disk

```bash
sudo env SIZE_MIB=4096 scripts/build-native-guest-image.sh \
  /path/app-base.qcow2 /var/lib/fluxvm/images/app.raw \
  target/x86_64-unknown-linux-musl/release/fluxvm-guest-agent
```

- Run it as root. The base is never modified. A partitioned cloud image (qcow2 or raw) has its root partition extracted
  into a flat ext4 first (`qemu-img`, `losetup`); the output needs no QEMU. The base must have a dpkg database
  (Debian/Ubuntu); cloud-init is apt-installed in the chroot if missing.
- `SIZE_MIB` grows the output before installing (default 1536). Make it large enough for the app plus working space.
- *Verified:* use `sudo env SIZE_MIB=4096 ...`. On the lab host `sudo -E` did not carry the variable through, so the
  build silently used the default size.
- *Verified:* never run two builds that write the same output path at once.
- `NETWORK=dhcp` (default) bakes a systemd-networkd DHCP config for the virtio NIC; `NETWORK=keep` leaves the base's own.
- *Unverified:* that your app's own services start at boot is up to the base image. Check with `fluxctl exec` after step 4.

## 3. Install the guest kernel

```bash
sudo scripts/install-guest-kernel.sh      # /var/lib/fluxvm/kernels/vmlinux-5.10.225-no-acpi, SHA-256 pinned
```

## 4. Write the template spec

`/var/lib/fluxvm/templates/app/spec.json`, modelled on [examples/fluxvm-native-agent.json](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/fluxvm-native-agent.json):

```json
{
  "name": "app",
  "backend": "flux-vm",
  "image": "/var/lib/fluxvm/images/app.raw",
  "kernel": "/var/lib/fluxvm/kernels/vmlinux-5.10.225-no-acpi",
  "vcpus": 1,
  "memory_mib": 512,
  "network": { "mode": "tap", "netns": true, "mac": "06:00:AC:10:00:02" },
  "ttl_seconds": 3600,
  "agent": { "enabled": true },
  "cloud_init": { "hostname": "app" }
}
```

- `network`: use `{"mode": "none"}` for an offline sandbox. To reach something on the host or a broker (for example a
  [credential broker](credential-broker.md)), use `tap` with `netns: true` and a `mac`. *Verified* to reach a broker
  from the guest. Pick a MAC that is unique per concurrent sandbox if you create several from one template
  (*unverified* what happens on a duplicate).
- `memory_mib`: keep it modest. *Verified:* a full snapshot of a 2 GiB guest took about 15-19 s (14.8 s measured in
  the #1126 note). With #1126 the snapshot calls wait 30 s plus 1 s per 16 MiB of RAM, so a 2 GiB guest no longer times
  out; without it, a 2 GiB snapshot fails with "Firecracker PUT /snapshot/create timed out", while 512 MiB worked.

## 5. Permissions that bit on the lab host

All *verified*:

- **The per-instance copy of the image must be writable.** A golden image at mode 0444, used in a mode that leaves the
  per-instance copy read-only, failed with "Permission denied" opening `root.raw`. Keep the golden writable by the
  hypervisor user, or use the image mode that copies it (and the copy keeps the source's mode).
- **The snapshot directory must not be under `/home`.** The service unit has `ProtectHome=read-only`, so snapshots
  cannot be written there.
- **The snapshot directory must be owned by root.** The hypervisor process lacks `CAP_DAC_OVERRIDE`, so a directory owned
  by another user is not writable to it even if the mode looks open.

Check the exact config key names for the image mode and snapshot directory in your build's `config.example.toml`;
this page does not repeat them because they were not re-read against the 0.4.34 build.

## 6. Use it

```bash
curl -sk -X POST $FLUXVM/v1/sandboxes -d '{"template":"app"}'     # or: fluxctl sandbox ... --template app
fluxctl exec <id> -- node --version
```

*Unverified:* the exact create body and CLI flags above (see [api.md](api.md) and
[oci-sandboxes.md](oci-sandboxes.md)); a template whose name is not a directory under `templates_dir` is read as a
raw spec.
