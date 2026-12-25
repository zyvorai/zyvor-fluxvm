# Linux from source, uninstall and limits

Building FluxVM from main, a first VM from that build, removal and Linux limits.

[Back to the README](https://github.com/zyvorai/zyvor-fluxvm/blob/main/README.md)

### Build from source

For `main` or other unreleased work.

```bash
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit     # the directory name matters
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm

./scripts/install-deps.sh                  # Debian/Ubuntu: build packages and Rust (uses sudo)
. "$HOME/.cargo/env"
sudo ./scripts/bootstrap-host.sh vmbr0     # QEMU, cloud-init tools, Cloud Hypervisor, Firecracker, a bridge named vmbr0
cargo build --release
./scripts/build-ebpf.sh                    # eBPF objects, required by the default dataplane
sudo install -m 0755 target/release/fluxctl target/release/fluxvm-hypervisor /usr/local/bin/
sudo mkdir -p /usr/lib/fluxvm/bpf && sudo cp dist/bpf/*.o /usr/lib/fluxvm/bpf/
sudo install -m 0644 config.example.toml /etc/fluxvm.toml     # only if you have none
sudo ./scripts/preflight.sh                # run after fluxctl is installed
```

To run the daemon as a service (the REST API, Studio, Kairon):

```bash
sudo install -m 0644 packaging/systemd/fluxvm.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now fluxvm
curl -i http://127.0.0.1:7788/readyz                          # 200 when ready
```

### First VM from a source build

You supply the base image. This uses an Ubuntu 24.04 cloud image and your SSH key:

```bash
sudo curl -fL -o /var/lib/fluxvm/images/ubuntu.qcow2 https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img
test -f ~/.ssh/id_ed25519 || ssh-keygen -t ed25519 -N '' -f ~/.ssh/id_ed25519
jq --arg key "$(cat ~/.ssh/id_ed25519.pub)" \
  '.cloud_init.ssh_authorized_keys=[$key] | .network.forwards[0].host_addr="127.0.0.1" | .egress={"mode":"open"}' \
  examples/qemu.json > my-vm.json
sudo install -m 0644 my-vm.json /var/lib/fluxvm/my-vm.json   # the AppArmor profile does not let root read specs under /home
sudo fluxctl --config /etc/fluxvm.toml create --spec /var/lib/fluxvm/my-vm.json
sudo fluxctl --config /etc/fluxvm.toml list
ssh -p 2222 zyvor@127.0.0.1                # once the guest has booted and cloud-init has run
sudo fluxctl --config /etc/fluxvm.toml delete <id>
```

The example uses user-mode networking with SSH forwarded to port 2222, and `ttl_seconds` is 900, so the VM is meant to be thrown away.

> **A user-mode guest has no network unless you give it an egress policy.** The default is `loopback`: where the egress filter is attached (it needs `bpftool` and the eBPF objects), only loopback traffic leaves the VM's QEMU process, so the guest cannot reach the internet and a port forward answers only from this host. The command above sets `open` for this one VM so cloud-init can install packages. Leave `.egress` out to keep the default, or use an [allow list](qemu-egress.md).

Day-2 verbs, network modes and remote daemons: [Getting started](getting-started.md).

### Uninstall

Delete your VMs first. For a release install:

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --uninstall    # VM images and state are kept
```

For a source build, from the repository directory:

```bash
sudo systemctl disable --now fluxvm 2>/dev/null || true     # only if you installed the service
sudo rm -f /etc/systemd/system/fluxvm.service /usr/local/bin/fluxctl /usr/local/bin/fluxvm-hypervisor
sudo rm -rf /usr/lib/fluxvm
sudo systemctl daemon-reload
sudo ip link delete vmbr0                                   # only if bootstrap-host.sh created it
sudo rm -rf /etc/fluxvm.toml /var/lib/fluxvm /run/fluxvm    # removes configuration, images and VM state
```

`bootstrap-host.sh` also installed distribution packages, `cloud-hypervisor`, `ch-remote`, `firecracker` and `jailer` in `/usr/local/bin`, firmware in `/usr/local/share/fluxvm`, and, where AppArmor is present, `/etc/apparmor.d/fluxvm`. Remove those only if nothing else uses them.

### Linux limits

- `fluxctl exec` and `ping` need the FluxVM guest agent inside the guest, which a stock cloud image does not have. Use an agent-ready image (Debian 12/13, Ubuntu 24.04/26.04, Fedora 45; build one, or pull a published one, which needs registry authentication: [docs/guest-images.md](guest-images.md)), or use SSH as above.
- On Ubuntu the enforced `fluxctl` AppArmor profile stops root reading specs under `/home`: keep them in `/var/lib/fluxvm` or `/etc`. To confine the daemon itself too, install `deploy/apparmor/fluxvm` and the drop-in `packaging/systemd/fluxvm.service.d/apparmor.conf` (`AppArmorProfile=fluxvm`): [how](install.md#apparmor).
- The release tarballs do not cover hosts older than glibc 2.35 (Rocky or Alma 9), and aarch64 packaging is marked experimental.
- Agent sandboxes and Firecracker need a guest kernel that a default install does not download: run `sudo fluxctl kernel fetch` once ([known issues](https://github.com/zyvorai/zyvor-fluxvm/blob/main/README.md#known-issues)).

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE).
> Under the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md), you
> may evaluate for 60 days on any number of nodes (no production use) and use up to 3 nodes, production
> included, without an Order; beyond that, subject to its terms (section 2), a paid Order is required. See [NOTICE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/NOTICE).
