# Changelog

## Unreleased

- **Fleet central can manage nodes whose daemon requires a token.** Central sent no token on VM, volume, snapshot, screenshot and stats requests, and the node agent none to its own daemon. List each node's token in `node-tokens.json` in central's state directory (used only when the node's name and address both match), and give the node agent `--fluxvm-token-file`. See `docs/operations.md`.
- **Outbound status now says what is enforced.** `fluxctl network egress`, `GET /v1/vms/{id}/network/egress`, `GET /v1/network/egress/defaults` and Studio's Network pages showed the stored QEMU egress policy (`loopback`, "Isolated") for guests it does not apply to, such as `vz` guests with ordinary NAT. They now answer `enforced` with the actual state, and `unknown` where it cannot be determined. **Behaviour change:** `policy` (and `source`) are null for a VM the QEMU policy cannot apply to, and the node default's `policy` is null on a host that cannot apply it (macOS, or the `legacy` dataplane). Changeset side effects of a `vz` guest with a network card are no longer declared `blocked` or `allow_listed` from a VM network policy or domain list. What is enforced has not changed.

## 0.4.37 (2026-12-26)

- **Security: VM image import could copy host files into the imported disk.** A file name in the OVF descriptor, or inside a disk (qcow2 backing or data file, VMDK extent or parent), was followed outside the image. **Behaviour change:** such images are refused, as is a disk whose converted contents begin like another disk image. Single-file disks, and split VMDKs beside their descriptor, import as before. See `docs/import-vmware.md`.
- **`exec` and `identity=unique` forks work on `apple.usernet` guests made with `fluxctl create`.** Without a working guest agent they log in over vsock with the daemon's SSH key, which only sandbox guests received, so they failed with `Permission denied (publickey)`. **Behaviour change:** `create` now authorises that key, for the cloud-init user, in a Linux `apple.usernet` guest. Existing VMs are unchanged.
- **`cloud_init.primary_nic` gives the primary card a static address from the first boot.** Its MAC, address, gateway and DNS go into the seed's `network-config`, so the guest never runs DHCP on it. Older daemons ignore the field. It cannot be combined with `static_network`.
- **Breaking for Go users:** the Go SDK module is now `github.com/zyvorai/zyvor-fluxvm/go` (was `github.com/zyvorai/fluxvm/go`). Update `go.mod` and imports.
- **A manual SDK release workflow** (`release-sdks.yml`, dry run by default) for PyPI and npm trusted publishing and the Go tag. Package metadata and READMEs say a paid Order is required before installation. Nothing has been published. See `docs/sdk-publishing.md`.
- **An OpenAI Agents SDK sandbox provider** (`pip install "./python[openai-agents]"`, `fluxvm.openai_agents`, openai-agents 0.30.x): a sandbox agent's commands, files, snapshots and resume on a FluxVM VM. Tested against a stand-in API that runs commands on the test machine; **not yet run against a real daemon or guest**. See `docs/openai-agents-sandbox.md`.
- **The Python, TypeScript and Go SDKs are ready to package; none has been published.** Each carries the licence text and registry metadata, README links are absolute, and `scripts/check-sdk-packages.sh` builds and installs all three from the built artifacts (CI runs it). The READMEs no longer say a timed-out command always returns a non-zero exit code: a VM guest agent answers with an error, which the SDKs raise. See `docs/sdk-publishing.md`.
- **Opt-in: run QEMU and Cloud Hypervisor without capabilities (`FLUXVM_VMM_CAPS`).** Under `fluxvm.service` the VM monitor is a root process with every capability. `FLUXVM_VMM_CAPS=none` on the daemon drops them all before exec and sets `no_new_privs`; a comma list keeps the named ones. Unset, nothing changes. The monitor stays uid 0, so this is not a user boundary, and no guest has been booted with capabilities dropped yet: see [Host hardening](docs/host-hardening.md#vm-monitor-confinement-qemu-cloud-hypervisor) for what may need one kept.
- **Security: the egress proxy could send a credential, and allow a request, to a host that was not allowed.** A `Host` such as `attacker.example?.api.github.com` passed the `github.com` suffix match for `egress_allow_domains`, grants and `credential_vault`, while the upstream request went to `attacker.example`. Ambiguous hosts are now refused with 403.
- **Security: credential grants are safer by default.** A grant is sent only over TLS unless it sets `allow_plain_http` (**behaviour change**), `TRACE`/`TRACK` never carry a credential, stopping a sandbox unbinds its grants from the address it gives up (another VM could inherit it), and a grant for an address another sandbox's grants hold is refused.
- **In-tree KVM: starting from a snapshot no longer waits for the disk copy to reach storage, on filesystems without reflinks.** The copy was renamed over the VM's disk, and ext4 writes a replacing file back inside that rename. The two are now exchanged atomically, and the old disk is removed in the background once the new one is synced. The daemon logs `snapshot start timing` (disk and VMM milliseconds).
- **`identity=unique` forks work on guests with systemd older than 244, such as Ubuntu 18.04.** `networkctl reconfigure` does not exist there, so the DHCP step failed and the fork was refused. `systemd-networkd` is now restarted instead. The guest image needs the new `fluxvm-guest-agent`.
- **`fluxctl ssh` and `port-forward` work on a VM created with SSH keys and no user.** cloud-init puts such keys on its default account, `cloud`, but both commands logged in as `root` and were refused.
- **`fluxctl start` relaunches a VM whose VMM crashed or was lost to a host reboot.** Until the daemon's reconcile saw it (never, without a daemon) the record stayed `running` and `start` answered without launching anything.
- **A failed `vz` start quotes only that launch's runner output**, not the events of earlier boots.
- **Live migration: an adopt-mode receiver now keeps the guest paused until `adopt`.** It used to start running the moment the stream completed, while the source still counted on being able to cancel and resume, so a cancel at that instant ran the guest twice on the shared disk. `adopt` claims the disk and then starts it, so the guest's pause now lasts until the orchestrator adopts. Receivers with post-copy enabled still start by themselves, which post-copy needs. The receiver reaper also no longer removes an adopt-mode receiver whose transfer completed but has not been adopted: its source is paused, so only the orchestrator may decide which copy to drop (`DELETE /v1/migration/receivers/{id}`).
- **Security: disk images and the VNC display are no longer open to local users.** VM root and data disks, clone bases, backups and restored or forked copies were created with default modes (`0644`), so any user on the host could read a guest's disk, including its cloud-init cache and secrets. They are now `0600`, and `fluxctl serve` restricts the ones already there (instances and `images/clones`; backups under `<state_dir>/backups` were already in a private directory; backup files you wrote elsewhere earlier are yours to `chmod`). A file with a POSIX ACL keeps the ACL mask (with read) and loses only the others bits, so users granted by name keep access. `vnc.sock`, `serial.sock` and `qmp.sock` lose the others bits whatever umask the daemon runs with (the VNC display has no password). `tpm/` is `0700`. **Behaviour change:** anything that read disks because they were world-readable, such as a node agent running as another user, needs an ACL: for Kairon's `kairon-node`, `sudo setfacl -R -m u:65532:rwX,d:u:65532:rwX /var/lib/fluxvm/instances` and `sudo setfacl -R -m u:65532:rX,d:u:65532:rX /var/lib/fluxvm/images`.
- **The Linux package now contains `fluxvm-container-run`.** The launcher for native Linux containers (`--runtime container`) was missing from `packaging/files.txt`, so a host installed from a release tarball had no launcher next to the daemon and `fluxctl doctor` reported it as not found, although it says the launcher ships in the Linux package. `install.sh --service` now installs it next to `fluxctl` and `--uninstall` removes it. Manifest and installer tests only; no release package was built.

- **Native Linux containers: health checks, `max_restarts` and named volumes; an exited container is recorded as stopped.** All three were refused. `-v NAME:/path[:ro]` binds a FluxVM volume directory (the same ones other sandboxes use, one holder at a time). `healthcheck` runs inside the container and, with the restart policy, restarts an unhealthy one; `max_restarts` caps restarts. The daemon does both (systemd keeps a plain `restart` policy), which also gives the direct manager a restart policy it did not have. A container that exits for good now shows `stopped`, with `fluxvm.runtime.exit_code`, instead of `running`. A non-root container's process now also dies with its launcher. CI runs real containers under both managers (`native-containers` workflow).

- **Security: cloud-init content and create requests are no longer readable by local users.** `user-data`, `meta-data`, `network-config`, the seed image, `vms.json`, `pools.json`, `vm-templates.json` and the copies of them in snapshots, hibernations, migration receivers, idempotency records and the console log were created with default modes, so any user on the host could read guest secrets (a Kubernetes CA private key, for example). They are now created `0600`, their directories `0700`, and a VM workspace `0711` (disks and sockets are still opened by path; nobody else can list it). `fluxctl serve` restricts what earlier versions left behind. **Behaviour change:** `fluxctl list` and VM name lookup run as a user other than the daemon's can no longer read the store; use the API or `sudo`. Disks are unchanged and still hold whatever the guest wrote to them, cloud-init's cache included. Rotate secrets that were on a host with untrusted local users.
- **Security: cloud-init content and create requests are no longer readable by local users.** `user-data`, `meta-data`, `network-config`, the seed image, `vms.json`, `pools.json`, `vm-templates.json` and the copies of them in snapshots, hibernations, migration receivers, idempotency records and the console log were created with default modes, so any user on the host could read guest secrets (a Kubernetes CA private key, for example). They are now created `0600`, their directories `0700`, and a VM workspace `0711` (disks and sockets are still opened by path; nobody else can list it). `fluxctl serve` restricts what earlier versions left behind. **Behaviour change:** `fluxctl list` and VM name lookup run as a user other than the daemon's can no longer read the store; use the API or `sudo`. (Disk images are covered by the entry above.) Rotate secrets that were on a host with untrusted local users.

- **`ip netns exec` into a running `netns` VM works again after a daemon restart.** `fluxvm.service` has its own mount namespace, so the named handle FluxVM created was not visible to the restarted daemon (`setting the network namespace "eph-..." failed: Invalid argument`) until the VM was restarted. `reconcile()` now re-binds the handle from the running VMM, as a VM start already did. Stop, start and delete worked before and are unchanged; no VM is restarted.

- **Published ports (`-p`) for native Linux containers, TCP and UDP.** `fluxctl sandbox run -p [HOSTIP:]HOST:CONTAINER[/udp]`, `ports` on the sandbox API and `-p` on both Docker surfaces now work for `--runtime container`. The daemon listens on the host address (default `127.0.0.1`) and, per TCP connection or UDP client, makes a socket inside the container's own network namespace and connects it to `127.0.0.1:CONTAINER`, then copies both ways: the container gets no interface, address or route, and the host's network (veth, NAT, firewall) is untouched, so it coexists with Cilium and the like. Ports are opened before the container is launched (one in use fails the create/start, naming it), closed on stop and delete, rebuilt after a daemon restart, and released 10 s after a container goes down. Limits: root daemon only (a rootless one refuses), the app sees clients as `127.0.0.1`, 32 ports per container, 256 connections per TCP port, 1024 flows per UDP port. `ExposedPorts` no longer blocks a Docker create (it only documents), `-p` with `--network host` is dropped like Docker does, and a Docker `HostIp` is kept. Not done: random host ports (`HostPort` empty uses the container port), `docker port`, rootless. Includes the design note `docs/design-native-published-ports.md`.
- **Native Linux containers: `lo` is now up in the container's network namespace.** A container's new network namespace starts with `lo` down, so nothing inside could reach `127.0.0.1`, not even itself (a server bound there was unreachable from its own client), although `docs/linux-runtime.md` promised loopback. The launcher now sets `IFF_UP` on `lo` (an ioctl, no `ip` binary) in the container's init, only when the container has its own network namespace (`container.net = none`); `--network host` is untouched. If it cannot, the container fails to start with the reason instead of running without loopback.
- **Docker API: `docker run -v` and `--mount type=bind` work for native Linux containers.** `HostConfig.Binds` and bind-type `Mounts` are mapped to `container.mounts` on both Docker surfaces (the built-in `docker.sock` and the `FLUXVM_DOCKER_API` adapter), with `ro`/`rw` honoured and SELinux/propagation words ignored; combined with `--network host` they are kept. Everything the bind-mount runtime enforces applies: the operator must list the directories in `sandbox.container.mount_roots` (a create without it answers 400 naming the setting), and the source must exist. Named volumes, tmpfs and anonymous volumes are refused by name; on a Mac a bind still answers 400.
- **Docker API: on Linux, `docker create/start` runs a native FluxVM container.** Both Docker surfaces (the built-in `docker.sock` and the `FLUXVM_DOCKER_API` adapter) created requests with the default trust, which `auto` sends to a microVM, so on Linux every create failed. They now ask for trust `trusted` (both sockets are 0600 in a 0700 directory), which `auto` resolves to a native container on Linux and to a microVM on a Mac as before. Native containers get Docker's semantics: the image's `User` else root (new optional `oci.default_user`, read only by the native runtime; the sandbox default stays `nobody`), a writable root, and `--network host` mapped to the host network. Published ports are refused with a message that says so instead of a macOS one; bind-mount refusal no longer sends a Linux user to a macOS command. Checked on an Ubuntu 26.04 host with a second daemon on its own sockets: create, start, `ps -a`, inspect, logs and delete of a container that printed `uid=0(root)`, wrote to `/` and exited 3. Not done: `docker load`, bind mounts and volumes, published ports, TTY.

- **`docker load` and `fluxctl oci load`: load a `docker save` / `podman save` archive into the native OCI cache.** The built-in Docker socket answered 501 to `POST /images/load` and there was no command, so an image that was not in a registry could not run in a FluxVM sandbox. The archive (plain, gzip or zstd, spooled under `<state_dir>/oci/tmp` and removed afterwards) is read through its `manifest.json`; each layer is copied into the blob store under the digest of its stored bytes (compression kept, a plain layer checked against the config's `diff_id`), and every tag plus the image ID is indexed. `oci_images::pull` looks there first, so a create of that tag, `fluxctl sandbox run` or a Kairon `spec.sandbox.oci.image` needs no registry, and `fluxctl oci prune` keeps the loaded blobs. Entry names are only compared with the manifest's, never used as paths; a symlink where a layer should be, a non-linux image, an unknown architecture, a missing file and an OCI-layout-only archive are refused with the reason. Not done: OCI-layout archives, listing a loaded image in `docker images` before it is used, `docker rmi` of one.

- **Bind mounts for native Linux containers: `fluxctl sandbox run --mount SRC:DST[:ro]` and `container.mounts` on the API.** The launcher had no mounts at all, so a container could not see any host data. It now binds host directories and regular files in (parents first, `:ro` as a read-only bind), making the mountpoint itself by walking the target one component at a time without following a symbolic link and binding from a descriptor opened on the source, so nothing in the image can redirect a mount. Because that hands the container part of the host, it is off until the operator lists the allowed directories in the new `sandbox.container.mount_roots`; a source must resolve under one of them, may not contain or lie inside the daemon's `state_dir`/`run_dir`, and is refused for tenant tokens and for untrusted code. A request that resolves to a microVM with mounts is refused instead of started without them. The container gets its own copy of the image root when it has mounts (the shared cache cannot grow mountpoints). The exported `--print-unit` profile lists `BindPaths=`/`BindReadOnlyPaths=`. Not done: named volumes, `docker run -v` through the Docker shim, tmpfs and propagation options.
- **AppArmor: the daemon profile now lets native Linux containers start (`--runtime container`).** On a host that enforces `deploy/apparmor/fluxvm` (the packaged default on Ubuntu) every start failed: first `systemd-run: Permission denied`, then `hard link ...: Permission denied` while unpacking an image with hard links (nginx, zoneinfo) or copying a `writable_root` rootfs, and a delete could not run `systemctl`. Both daemon profiles (`fluxctl`, `fluxvm`) gain `systemd-run` and `systemctl` exec rules, systemd's private socket and the system bus, and the `l` permission on `/var/lib/fluxvm/ctr/**` and `/var/lib/fluxvm/instances/**` only. `scripts/test-apparmor-profile-rules.sh` checks all seven in both profiles. Found on an Ubuntu 26.04 host by reading the kernel's denials; with the rules, a container ran to completion, a long-running server on the host network answered, and delete cleaned up. Parsed with `apparmor_parser -Q` on that host; the shipped profile itself was not loaded there (its copy carries the same rules).
- **Docs site: the deploy workflow follows the runner variable too.** `pages.yml` still asked for the self-hosted `zyvor-build` runners, which do not exist, so the site was never deployed (the Pages URL returned 404). It now reads `ZYVOR_BUILD_RUNNER` like the other build jobs.
- **Studio: Stop and Restart on a machine's page now ask first.** The Machines list already did; the detail page acted at once. The dialog says everything running in the machine is interrupted.
- **Studio: three small machine-page fixes.** Clone is greyed out unless the machine is stopped, with a tooltip saying why (it used to be clickable and answer with a toast that vanished). When the Console's Shell tab cannot connect, the error now says the shell needs the guest agent and that the Serial tab works without it. Stopping or starting a machine now clears the Console tab's old terminal output.
- **CI: a switch to run the build jobs on GitHub-hosted runners.** Set the repository variable `ZYVOR_BUILD_RUNNER` to `"ubuntu-latest"` and `build-and-test`, `container-image`, `website`, `site-check` and `ui-check` leave the `zyvor-build` runners; unset it and nothing changes. Added because those jobs stayed queued for hours when no `zyvor-build` runner was online. See docs/DEVOPS.md.
- **Studio and audit: clearer backup messages.** The hourly `fluxctl kube backup run-due` poll is no longer written to the audit log when it takes no backup and fails nothing (it read "backed up run-due: worked" every hour on a host with no cluster); a poll that does take a backup or fails still is. The Backups card no longer lists a folder that holds only a `schedule.json` for a cluster that no longer exists (it showed `Backups: dbg-tok`); a folder with a backup in it, or a cluster that still exists, is still listed. The Home Backups tile now says it counts machine disk backups ("No machine has a disk backup yet"), because the k3s cluster backups are a separate list.
- **Docs: OpenShift design page (`docs/cloud/openshift.md`), offline only.** How OpenShift differs (RHCOS, SCC `restricted-v2`, SELinux, Routes, OLM, OAuth, registry, ROSA/ARO/OSD), Kairon plus FluxVM as the VM layer compared with how KubeVirt packages itself, two architectures, a per-product matrix, a proposed custom SCC for `kairon-node`, and recommended chart changes. The Veyron and Kairon charts were rendered and checked statically against PSA and `restricted-v2` rules; the planned k3s run did not start (host disk headroom) and nothing was run on OpenShift.
- **KMS envelope encryption for backups: a data key per backup wrapped by AWS KMS, Google Cloud KMS, Azure Key Vault or a local KEK file (unit-tested against in-process fakes, never run against a real KMS).** New `fluxvm_backup_s3::kms` with a `KeyWrap` trait and four drivers: `local` (AES-256-GCM KEK in a 0600 file, with `previous` keys for rotation), `aws-kms` (`GenerateDataKey`, `Encrypt`, `Decrypt` over the JSON 1.1 protocol, SigV4 service `kms` through the S3 signer and the existing credential sources), `gcp-kms` (Cloud KMS `:encrypt`/`:decrypt`) and `azure-keyvault` (`wrapkey`/`unwrapkey`). GCP and Azure get a small bearer-token source (env, file, opt-in metadata, GCP workload-identity federation, Entra client secret or federated assertion) with the same refresh machinery; service-account key JWTs and ADC files are not implemented. A backup request's `encryption` takes `{"kms": {"driver": ...}}` instead of `keyId`/`key`; the layer format is unchanged, one data key encrypts every layer of a backup, and the wrapped key, the id of the KEK that wrapped it and the context (the backup's key directory, authenticated by the KMS) go in the manifest, which becomes version 2 only when a layer has a wrapped key (everything else still writes version 1; older builds refuse version 2). Restores open each backup with the key id recorded in its manifest, so rotating the configured key leaves old backups readable. Fails closed: a wrong key, changed context, tampered wrapped key or unreachable KMS is an error, never plaintext. Keys are zeroized on drop and never logged. `fluxctl doctor --backup-target FILE` checks an `encryption.kms` block without network and `--probe` also wraps and unwraps 32 random bytes under a throwaway context; `fluxctl backup-verify check --target` unwraps with it. Scheduled verify jobs do not take a KMS block yet, and no command re-wraps existing manifests yet. REST `CbtEncryption` is documented in the OpenAPI schema. Docs: `docs/cloud/kms-envelope-encryption.md` (design, rotation, failure modes, proof table; IAM sketches are unreviewed).
- **Cloud hosts: detection, nested-virtualization preflight and a metadata guard (unit-tested, never run on a real cloud).** `fluxctl doctor` recognises AWS, GCP and Azure from DMI/SMBIOS (`/sys/class/dmi/id`) without calling any metadata service, and on such a host adds the provider, a KVM/`vmx`/`svm`/`nested` preflight with provider-specific fixes (red only when a VM backend such as QEMU is installed, otherwise yellow) and a metadata-guard check. `fluxctl doctor --probe-metadata` (off by default) also reads the instance type with IMDSv2, `Metadata-Flavor: Google` or `Metadata: true`, one request with a one-second timeout. New `[network] block_metadata_from_guests = "auto" | true | false` (default `auto`): when a cloud is detected, `fluxctl serve` installs nftables tables `inet` and `bridge` `fluxvm_metadata_guard` that drop guest forward traffic to 169.254.169.254, fd00:ec2::254 and 168.63.129.16 (with `true` the daemon refuses to start if it cannot). Non-cloud hosts are unchanged by default. `fluxvm-agent node` adds a `cloud=aws|gcp|azure` heartbeat label. Not covered: QEMU user-mode networking (loopback-only by default) and the macOS userspace gateway. Docs: `docs/cloud/fluxvm-on-a-cloud-vm.md`, `docs/doctor.md`, `config.example.toml`.
- **Backups to cloud object storage: credential sources, GCS interoperability and Azure Blob.** `fluxvm-backup-s3`'s `ObjectStore` trait gains `get_range`, `head` and `list` (directory and in-memory stores too) and the S3 client retries transient failures (connection errors, 408, 429, 5xx) with backoff. S3 targets take a `credentials` source beside the static keys (`static`, `env`, `shared-file`, `web-identity` with `AssumeRoleWithWebIdentity` against a configurable STS endpoint and a token file re-read on every refresh, and `instance-metadata` for ECS or IMDSv2 only with `"enabled": true`); session credentials are refreshed `refreshMarginSecs` (default 300) before they expire, and once after an `ExpiredToken` answer. `"flavor": "gcs"` selects Google Cloud Storage's S3 interoperability endpoint (region `auto`, HMAC keys; Object Lock refused). New `azure_blob` target (SharedKey or SAS, hand-written signing, block upload, ranged reads, list, delete; no Entra tokens or immutability policies). Existing target JSON and `fluxctl backup` are unchanged. `fluxctl backup-verify job add` gains `--credential-source`, `--gcs` and `--azure-*` flags; `fluxctl doctor --backup-target FILE` validates a target without network and `--probe` puts, reads back and deletes one tiny object. REST `CbtTarget` and the backup capability list accept `azure_blob`; the Studio CBT form is not updated. Proven only against in-process fake S3, STS, metadata and Blob servers (SigV4 and SharedKey signatures verified, refresh tested on a fake clock); never run against a real cloud. Docs: `docs/cloud/backups-object-storage.md` (IAM and role sketches are unreviewed).
- **Studio: sessions no longer end surprisingly.** Defaults are now 4 hours idle (`auth.session_idle_minutes = 240`, was 30) and 24 hours in all (`auth.session_max_hours = 24`, was 12); the names and the minimum of 1 are unchanged, and explicit settings still win. Studio shows a banner within 5 minutes of either limit ("Stay signed in" refreshes the idle limit; for the 24-hour limit it shows the time and "Sign in again" returns to the same page). When a session has ended, Studio goes to the sign-in page with the route kept and says why, and after sign-in returns to that page (the route is only a same-origin `#/` fragment). `GET /v1/auth/session` now also returns `max_seconds`, `expires_at` and `now` for a signed-in cookie session. Opening Studio from a link on another site works on the first load while the cookie stays `SameSite=Strict`: a cookie-less cross-site `GET` navigation to the Studio page gets a tiny page (`/console/hop.js`) that re-navigates same-origin once (`?_hop=1`, removed on load, loop-guarded). Docs: `docs/studio-access.md` (limits, hop, troubleshooting), `docs/api.md`, `docs/public-access.md`, `config.example.toml`. Not changed: the fleet console (`fluxvm-agent`).
- **Docs: stack guide fixes from the 2026-12-19 end-to-end run.** The Veyron image is public (the table said private). The guest-image download in step 1 is gone because the installer already fetches it. The Kairon and Veyron steps now set up the node relay (`console.enabled=true`, VM-socket ACL and `UMask=0002`, `VEYRON_KAIRON_NODE_URL`, `VEYRON_KAIRON_NODE_TLS_INSECURE`, `KAIRON_NODE_CONSOLE_TOKEN`) so logs, snapshots and the console work, and the "console not run" note is replaced by the 2026-12-19 browser result. New "Sign in through Haven" section (Studio has no OIDC login; the role claim is read from the ID token pasted on its token page).
- **Docs: the whole-stack guide and the 0.4.36 pins.** New `docs/stack-guide.md` puts FluxVM, k3s, Kairon and Veyron on one Linux host in order, with a version table, a verification checklist and a proven/not-proven table (run twice on a fresh Ubuntu 24.04 VM). Install commands now pin 0.4.36 and the "not yet released" notes are gone. `docs/cli-reference.md` is regenerated from 0.4.36.

## 0.4.36 (2026-12-18)

- **`install.sh --service --yes` now leaves a fresh Linux host ready.** It refreshes the package lists (`apt-get update`, or the dnf/zypper/apk equivalent) when they are empty or a first install fails, instead of failing with "Unable to locate package libhivex0"; installs the eBPF objects from `lib/bpf/*.o` into `/usr/lib/fluxvm/bpf` (so `/readyz` is not "missing BPF object"); installs the VM prerequisites (qemu, qemu-utils, cloud-image-utils or the distro's names) when run as root with `--yes` (`--no-deps` skips them, and every other case prints one `Next: install the VM prerequisites` line); fetches and SHA512-verifies the Debian 13 base image into `/var/lib/fluxvm/images` as root, and otherwise says plainly that no image was fetched and how to get one. The install URL in the usage and in `--join` commands is now the raw GitHub URL and the closing docs link points at `docs/install.md` on GitHub (the Pages site is not published). `website/static/install.sh` is again identical to `scripts/install.sh`.


- **Docs: end-user guides and a curated site.** A stranger can now install, use, upgrade, troubleshoot and remove FluxVM from `docs/`
  alone. New: `docs/upgrade.md`, `docs/uninstall.md`, `docs/backup-daemon.md`, `docs/glossary.md`, `docs/studio-guide.md`,
  `docs/integrations.md` (one row per integration with the repository's own proof level), `docs/stack-guide.md` (placeholder) and
  `docs/cli-reference.md`, generated by `scripts/gen-cli-reference.sh` (`--check` fails when it is stale). `docs/install.md` is now
  the Linux install guide for a fresh Ubuntu 24.04 host (requirements and ports, the eBPF objects and QEMU packages, a base image,
  the first VM, the `loopback` egress default and how to open it, AppArmor and its drop-in, first admin, TLS, tokens) with a "which
  version has what" table; `fluxctl user` and `fluxctl token` are marked as needing 0.4.36 or newer (not yet released). `docs/getting-started.md` is the single
  getting-started page (the two copies under `docs/user/` are pointers). The working install command is the
  `raw.githubusercontent.com` one until the Pages site is published. Fixes: `docs/DOCKER-API.md` said `fluxctl daemon` (it is `serve`);
  `docs/studio-access.md` said sessions are only in memory (they persist by default); README and Mac notes agree on macOS versions
  and the bundled engine (0.4.21). The site sidebar (`website/sidebars.ts`) is curated into Start, Use, Run it, Maintain, Solutions
  and Reference; research, roadmap, phase, set and report notes moved to `docs/internal/` (or stay in place and are excluded from
  the build where a workflow or script reads them by path). `PR_BODY*.md` and `README-FIRST.md` at the repository root were removed.
- **Studio: "Your sessions" with "Sign out other devices".** Access and audit now lists your own sign-ins (when each started, when it was last active, which one is this device) and can end one or all the others. New routes `GET /v1/auth/sessions`, `DELETE /v1/auth/sessions/{id}` and `DELETE /v1/auth/sessions`: cookie session only, CSRF token required on the DELETEs, only the caller's own sessions, never the session id, cookie or CSRF token (each row has an opaque short id), and the session in use is never ended. Each revoke is saved at once (so it holds across a restart) and written to the audit log as `auth.session.revoke` / `auth.session.revoke_others`. Builds on the persisted sessions above.

- **fluxvm-mesh: clippy-clean TLS setup (no deprecated rustls builders).** All `ServerConfig::builder()` / `ClientConfig::builder()` calls
  now go through `builder_with_provider(ring)` plus the safe default protocol versions (TLS 1.2 and 1.3), so `cargo clippy -p fluxvm-mesh
  --all-targets -- -D warnings` passes. Provider, protocol versions, client-auth and certificate verification are unchanged. The one
  unavoidable `#[allow(deprecated)]` (rustls 0.23.48 deprecates `ring::default_provider()` and offers no other ring provider) now lives in
  `tls_provider.rs` instead of at every call site. No behaviour change.

- Studio sign-in now survives a daemon restart or upgrade. The session signing key and open sessions are saved to `<state_dir>/studio-sessions.json` (mode 0600, written atomically); idle and 12-hour limits still apply, and sign-out, a password change or removing the user still end a session. Set `auth.persist_sessions = false` to keep them in memory only, as before.

- **Studio: compact page headers, clearer Home wording.** The big title block on every page is smaller (and drops its icon on short windows) so the table or list starts on the first screen of a laptop. Home's cluster headline now says "host" for a machine that runs a daemon ("1 of 1 host needs attention"), so it no longer contradicts the Machines tile, where a machine is a VM. The empty Backups page has a Go to Machines button.
- **`fluxctl token rotate` works on the only credential, and Studio rides out a daemon restart.** `token rotate NAME` replaces the value
  without `--yes` (accepted but never needed), prints it once on stdout, keeps the config at 0600; `--keep-old` leaves the old value valid
  as `NAME-previous` until you `token revoke` it. The sign-in page and an open Studio page show "FluxVM is restarting, retrying..." while
  the daemon is briefly unreachable and reconnect on their own.
- **Studio motion and graphics.** Home tile numbers count up and the sparklines wipe in; a tile pulses once when its colour changes;
  pages fade in on navigation; the status dot of a machine that is starting or stopping breathes; the FluxVM mark on the sign-in card
  slides its blue block in once; the empty-state line art draws itself in, and the Alerts "All clear" page has its own illustration.
  Every new animation is off under `prefers-reduced-motion` (the art is then shown fully drawn). No daemon change.
- **Studio Home: five summary tiles and a one-line next action.** Home now opens with Machines, Memory, Disk, Backups and Alerts as
  coloured tiles (each links to its page; machines and memory carry a sparkline) so the state of the host is readable without
  scrolling. The "Next best action" card became one line with the severity, the action and a copy button; "Why and how" opens the
  reasons and the command. Memory and disk turn yellow at 80 % and red at 92 %; a host that reports nothing shows "-" instead of 0 %.
  No daemon change. `docs/studio-coverage.md` regenerated (Home now reads `/v1/alerts`).
- **FluxVM has its own logo: a white F on a dark squircle with one blue block, in the same family as the Velora mark.** The old icon was a
  blue-gradient square with an F. The new mark is used for the Studio and Fleet favicons, the sign-in page, the header, the FluxVM for
  Mac page (favicon and apple-touch icon) and `docs/social/fluxvm-logo.svg` / `-1024.png`. The header and sign-in logo are now one CSS
  background (`.fx-logo`) instead of a gradient plus a clipped pseudo-element, so there is one drawing to keep in sync. The Zyvor
  company mark on the website is unchanged. The committed `ui/*/dist` bundles are rebuilt.
- **Restart hint on a headless Mac.** `fluxctl token ...` and `fluxctl studio publish` looked for the daemon's launchd job only in the console user's domain, and `/dev/console` is owned by root when nobody is at the screen (a Mac reached over ssh), so they said "no FluxVM launchd job is loaded" while `sh.brew.fluxvm` was running. They now also try the shell user's own domain and the user behind `sudo`, never root.
- **AppArmor: let the daemon run `--version` on the container and Kubernetes tools it detects.** On a host with the enforced `fluxctl`
  profile (the demo host), Studio showed "version unknown" for Podman and k3s because the profile had no exec rule for them: the kernel
  logged `apparmor="DENIED" operation="exec" profile="fluxctl" name="/usr/bin/podman"` (and `/usr/local/bin/k3s`) and the probe got
  `Permission denied`. `deploy/apparmor/fluxvm` now allows `rix` (run inside the same profile, no new privileges) for k3s, rke2, k0s,
  kubelet, kubectl, k3d, kind, colima, docker, dockerd, podman, containerd and crio in the standard bin directories. No child profile,
  so none of the build-image behaviour reverted in #1157 is touched.
- **Studio first-run wizard: `#/setup` (Setup guide), linked from Home while setup is unfinished.** After an install a user had to read
  `docs/studio-access.md`, run `fluxctl user add`, restart the daemon and work out how to reach it. The new page reads what the
  daemon already reports and shows, read-only: the host readiness verdict (`/v1/host/details`), what was detected (`/v1/environment`),
  whether sign-in exists (`/v1/auth/session`: `login_enabled`, `setup_required`), and the listen address and TLS state; then the exact
  copy-paste commands for each missing step: the first user (`fluxctl user add admin --role admin`, password at a hidden prompt), the
  restart for your platform (`sudo systemctl restart fluxvm`; on a Mac both the `launchctl kickstart` line for `fluxctl service install` and `brew services restart zyvorai/tap/fluxvm` for Homebrew, with `launchctl list | grep -i fluxvm` to tell which), the ssh
  tunnel for a laptop, and `fluxctl studio publish` (plan, then `--apply`) for HTTPS. It never asks for or shows a password or a
  token and has no form field; creating users stays a CLI action. Home shows a "Finish setting up" card until the host is ready and
  sign-in is on (it can be hidden per browser). New read-only route `GET /v1/setup/status` (any role, refused for a tenant token):
  `listen`, whether it is loopback, TLS / mTLS / trusted proxy, the number of API tokens (never the tokens), OIDC and whether password
  login is configured; no paths or secrets. It has a golden fixture (`ui/dev/fixture/setup-status-linux.json`), a self-test probe and
  an entry in `docs/studio-coverage.md`.
  
- **Detection says the real reason a version is unknown; the Docker page finds the docker CLI that detection finds.** (1) The
  `--version` probe now reports why it got nothing (not executable or writable by others, could not be started with the OS
  error, no answer within 5 s, exit status with the first stderr line, or output without a version) instead of a fixed list of
  guesses, runs from `/` with a clean environment plus a standard `PATH`, captures stderr, waits 5 s instead of 2 s, and no longer
  lets a background child holding the pipe stall the scan. The cause of the demo host's podman/k3s "version unknown" was not
  reproduced by hand (the same command works under the unit's sandbox settings), so the new note will name it after the next
  deploy. (2) On a Mac the daemon runs under launchd with no `/opt/homebrew/bin` on its `PATH`, so Studio's Docker page said
  the docker command was not installed while detection listed docker 29.10.1. One helper, `detect::find_executable`
  (standard directories first, then `PATH`), now serves the scan, the Docker page, `fluxctl docker context` and `fluxctl doctor`.
- **Fix: stopping a paused VM no longer waits the full 10 s grace period; stop, start and lock waits are now measured.** `stop` asked
  the guest to power off with QMP `system_powerdown` even when the VM was paused. A paused guest has no running vCPUs, so it never
  sees the request: the stop waited the whole 10 s (`GRACEFUL_SHUTDOWN_WAIT`) and then killed QEMU, so a stop (and a `restart`) of
  a paused VM always took 10 s or more and was never a clean shutdown. A paused VM is now resumed first (best effort), then asked.
  This is the one cause of "power actions can take tens of seconds" that code reading proves; others (a guest that ignores the
  power button, slow sidecar or network teardown, waiting behind a snapshot for the VM lock) need a host to tell apart, so each
  stop now logs one `vm stop timing` line (`was_paused`, `lock_wait_ms`, `ask_ms`, `grace_wait_ms`, `terminate_ms`, `teardown_ms`,
  `total_ms`, `exited_gracefully`, `forced_kill`), a wait of 1 s or more for the per-VM lock is logged, and `/metrics` gains
  `fluxvm_vm_stop_total`, `fluxvm_vm_stop_duration_ms_total` and `fluxvm_vm_stop_forced_total`. Every start logs `vm start timing`
  with the cgroup's `memory.current` (what `GET /v1/vms/{id}/stats` reports), so a restore that shows a few MiB for a guest of GiB
  can be told from a restore that is still loading. Unit-tested with fakes; **not yet verified on a host**. README Known issues
  updated: the restore memory issue was already fixed by #1084 (0.4.33), the power one is only partly mitigated.

- **A default install can get a Firecracker guest kernel with one command: `sudo fluxctl kernel fetch`.** Agent sandboxes and
  Firecracker need a guest kernel that a default install does not ship, and the installer downloads none on its own. The new command
  downloads the pinned Firecracker CI `vmlinux` 5.10.225 (the same file and SHA-256 as `scripts/install-guest-kernel.sh`; a unit test
  keeps the two lists equal), refuses and deletes it if the digest differs, and installs it as `/var/lib/fluxvm/kernels/vmlinux`
  without overwriting a `vmlinux` you put there. `--dry-run` prints the URL and digest, `--from-file F` verifies a local file with no
  network, `--dir D` installs elsewhere. It runs only when you run it; no test or daemon path downloads anything. **Behaviour
  change:** when `firecracker_kernel` is unset and `/var/lib/fluxvm/kernels/vmlinux` is a file, the daemon now uses it (so a fetched
  kernel works without editing the config, and `backend: "auto"` then chooses Firecracker); a configured path is never replaced.
  `fluxctl doctor` gains a `guest kernel` line (a warning when Firecracker is installed and there is no kernel, with the command to
  run), the create refusal names the command, and `install.sh` lists it under Next. Verified: unit tests; no real Firecracker VM was
  started with a fetched kernel yet.
- **`scripts/live-test-linux-backends.sh`: a repeatable qemu / Cloud Hypervisor / Firecracker check against a running daemon.**
  For each backend it creates one `nc-<backend>-<pid>` machine, runs stop, start, pause, resume, snapshot, restore and delete, prints
  PASS or FAIL per check, and skips a backend (with the reason) when the daemon reports it unavailable or no image is given. It acts only
  on machines it created, checking the `nc-` prefix before each change, starts no daemon and downloads nothing.
  `scripts/test-live-linux-backends-logic.sh` runs it against a stub daemon in CI (offline). **Not yet run on a host.**

- **New: `fluxctl token list|create|rotate|revoke` for the static API tokens.** `create NAME` and `rotate NAME` make 256 random bits
  from `/dev/urandom`, write the `[[auth.tokens]]` entry (comments and other keys kept, written atomically, mode 0600) and print the value
  once, alone on stdout; `list` shows names, roles and tenants only; `revoke` removes an entry and refuses to remove the last credential
  without `--yes`. The daemon stores and compares tokens in plain text and reads them only at start, so each command prints the exact
  restart command, and `rotate` has no `--grace` (an entry has no expiry; overlap two tokens with `create`/`revoke` instead, see
  docs/studio-access.md). `--kube-secret NS/NAME[:KEY]` also stores the value in a Secret through `kubectl apply` on stdin, only when passed.
  Tokens never appear in arguments, logs or errors (kubectl output is scrubbed of the value).

- **Fix CI: the AppArmor-enforced build-image smoke passes again (reverts the `version_probe` child profile).** With the
  `Cx -> version_probe` rules and the `fluxctl//version_probe` child profile from #1153 loaded, `fluxctl build-image` under the
  enforced profile ran `apt-get install tree` in the guest and failed with `E: Unable to locate package tree` (the guest package
  lists were not populated); the same build unconfined, and with the previous profile, passes. The hunk is reverted until the cause
  is found, and `scripts/test-apparmor-build-image.sh` now prints the kernel AppArmor log when the build fails. Host detection
  versions stay null under the enforced profile in the meantime. Also restores `CHANGELOG.md`, which #1155 emptied by accident.
- **Fix host detection on a real Kubeza host: no phantom kubeadm finding, and versions are read again.** (1) `/var/lib/kubelet` no
  longer counts as kubeadm evidence (k3s/Kubeza put their embedded kubelet data there, and `fluxvm.service` itself creates it);
  kubeadm/kubelet is reported only for a kubelet unit or `/etc/kubernetes/{kubelet.conf,admin.conf,manifests}`, and a `kubelet`
  process or binary is ignored when another distribution (k3s, rke2, k0s) is on the host. (2) Every finding had `version: null`
  because the shipped AppArmor profile `fluxctl` denied the `--version` exec (`apparmor="DENIED" operation="exec"
  name="/usr/local/bin/k3s"`); the child-profile fix for that (`fluxctl//version_probe`) is reverted for now
  (see the CI fix below), so versions stay null under the enforced AppArmor profile until a verified profile lands. When a version still cannot be read the finding's `note` says
  why (binary could not be run, or no binary), a Kubeza cluster that asks for a login says the node count is unknown, and Studio
  shows `note` for any finding and prints node counts only as `ready/total nodes ready` or `N nodes`.
- **Fix (macOS): the daemon and the CLI now agree on one default config file, `~/.config/fluxvm/config.toml`.** Before, a launchd or
  Homebrew service ran `fluxctl serve` with no `--config`, so sign-in could not be enabled and `fluxctl user add` needed `--config`,
  while `fluxctl config path|set` used a file the daemon never read. Now `serve`, `config check|path|set|...`, `user ...`,
  `studio ...` and `service install` all use `--config`, else `FLUXVM_CONFIG`, else that file when it exists (no file, no change).
  `serve` and `config check` print which file they use or that there is none; `service install` writes `--config FILE` into the
  LaunchAgent when a config file exists. Existing plists, including Homebrew's, are not rewritten. **Behaviour change:** a Mac that
  already has `~/.config/fluxvm/config.toml` (for example from `fluxctl config set`) now has the daemon load it at its next start.
  Linux is unchanged (`/etc/fluxvm.toml` through the unit's `--config`).
- **Fix: `fluxctl user add` no longer says "no restart is needed" for the first login.** The daemon decides at start whether sign-in
  is on, so a restart is needed when `auth.users_file` was just added to the config, and after the very first user (until then a
  loopback caller may still be an anonymous admin). `user add` now says so and prints the exact command: `sudo systemctl restart
  fluxvm`, `launchctl kickstart -k gui/<console uid>/dev.zyvor.fluxvm`, or `brew services restart zyvorai/tap/fluxvm`, chosen by
  asking launchd which job is loaded. The restart stays manual on purpose: a daemon that began requiring credentials by itself
  would cut off token-less local programs. A new `user add` also creates a missing config folder and file (0600).
  `docs/public-access.md`, `docs/ui.md` and `docs/studio-access.md` match.
- **Fix: `fluxctl studio publish --apply` is refused on macOS.** It assumed root-owned `/etc` and `/var/lib/fluxvm` and restarted
  `gui/<euid>/dev.zyvor.fluxvm` (`gui/0` under `sudo`), ignoring a Homebrew `sh.brew.fluxvm` job. The plan still prints, uses the
  default config path and names the restart command for the launchd job that is loaded in the console user's domain; applying is
  done by hand with the Caddy recipe in `docs/studio-access.md`.
- **Studio publish firewall: says what it covers, and `--public-interface` is repeatable.** The nftables table drops the daemon port
  on the interfaces it names (the default route's plus each `--public-interface`), as one `iifname { ... }` set. Other interfaces
  that carry an address are listed in the plan as not covered (pod and node networks as left alone on purpose, since a rule there
  would cut the gateway off from the forwarder). Not a behaviour change for a single public interface.
- **Docs: Homebrew wording made consistent.** The formula (`zyvorai/tap/fluxvm`) and the macOS tarballs were withdrawn after 0.4.21
  (the tap holds no `fluxvm` formula; no later release has a macOS package). `docs/install-macos.md` is now headed as a page for
  existing Homebrew installs, and the signing, launchd, cloud and sandbox pages no longer present `brew install` as current.
- **Docs: one page for reaching and signing in to Studio and the API on Linux and macOS (`docs/studio-access.md`).** A three-path
  quick start (local, ssh tunnel, published with a login), what runs where, local sign-in with no default account (`fluxctl user
  add|list|passwd|remove`, roles, lockout, sessions, CSRF), API tokens and the service-token pattern, every remote-access option with
  exact commands (tunnel, `studio publish`, Caddy and nginx by hand, direct TLS), firewall notes, Linux and macOS specifics and a
  troubleshooting table. README, `docs/ui.md`, `docs/macos.md`, the install pages and `docs/public-access.md` link to it.
  `public-access.md` now says to restart the daemon once after the first user is created.
- **`fluxctl studio publish | status | unpublish`: publishing Studio is one idempotent, reversible command.** It prints a plan
  (`--dry-run`, the default) and with `--apply` does what used to be done by hand over ssh: a service token for machine clients
  (random, 0600, never printed; written to a Kubernetes Secret, with a refusal to turn auth on while an anonymous consumer such as
  `kairon-node` has no token), `users_file` and `trusted_proxy` in the config with comments kept and the result linted, the first
  admin at a hidden prompt, a safe daemon restart (VM count checked, config restored if the daemon does not come back), a systemd
  socket-activated forwarder so pods reach the loopback daemon (no `listen` change), a persistent nftables table `inet fluxvm_studio`
  for the daemon port, a self-signed or cert-manager or existing TLS Secret, and the Gateway, HTTPRoute, Service and EndpointSlice
  (a free listener port is chosen; a shared LoadBalancer Service is only changed with `--allow-modify-gateway-service`) or a Caddy/nginx
  block (`--mode proxy`, also macOS). Everything is recorded with backups in `/var/lib/fluxvm/studio-publish.json`; `unpublish`
  restores the config byte for byte. `studio status` runs the health checks and warns about certificate expiry and credential files
  readable by others. `install.sh --service --studio-expose gateway|proxy` (or `STUDIO_EXPOSE`, `STUDIO_HOST`) and
  `fluxctl service install --expose ...` call it. `fluxctl service expose` stays as a print-only legacy command.
  Tested against a fake host and fixture trees (golden plans for a k3s demo host, a plain Linux host with nginx, macOS); not yet
  against a real cluster. See docs/public-access.md.
- **Fix: Studio's self-test probes now match what the daemon really returns.** `/v1/host/memory` (`mem_total_mib`), `/v1/host/pressure`
  (`cpu_some`, `memory_some`, ...) and `/v1/vms/{id}/disks` (`items`, with `size_bytes`) were probed for the mock's shapes and failed
  against a real daemon. The mock servers return the real shapes now, the disk resize box pre-fills from `size_bytes`, and a new test
  (`ui/node/src/probeShapes.test.ts`) checks every probe's declared fields against the Rust handler source.
- **Studio: Platform, Network and Host pages for the rest of the host and cluster routes.** Node gets Storage (where the disk goes),
  GPU bind and release behind a preflight and the device address typed, mediated devices, and on a Mac the host overview, the
  capability table and the macOS restore image. Network gets Observe (flows, history, datapath flows) and Capture (bounded, typed
  confirmation), details of networks, groups and policies, remote identities, DNS refresh and the nftables snippet. Kubernetes gets
  Upgrade and backups (preview, typed name, backup schedule, recent operations); Mac gets Disk. A read-only session sees changes
  disabled with the reason. Binding any PCI function and the hibernation check stay API/terminal only (reasons in
  docs/studio-coverage.md).
- **FluxVM and Studio now notice the Kubernetes and container runtimes already on the host, and show real host details.**
  New `GET /v1/environment` finds k3s/Kubeza (a unit named `zkube-server` is found by its description and process),
  RKE2, k0s, MicroK8s, kubeadm, Docker, Podman, containerd (system and k3s-embedded) and CRI-O, and on macOS Docker Desktop,
  Colima, OrbStack, Rancher Desktop, Lima, UTM, QEMU, vfkit, krunkit, docker and kubectl. Read-only and cached for 10 s: it stats
  paths, reads unit descriptions and process names, and runs `--version` of a fixed list of binaries; it never reads a
  kubeconfig, token or certificate unless listed under the new `[detect] extra_kubeconfigs`. `GET /v1/host/details` reports the
  machine (OS, CPU, memory, disks, network, PCI, tools and versions) and a "ready to run VMs?" verdict with reasons, on Linux
  and macOS. `GET /v1/kube` and `GET /v1/docker` gain a separate `detected` array (existing fields unchanged). Studio shows
  "Detected on this host" on the Kubernetes, Docker and Home pages, honest empty states, and Host details on the Host page.
  `/v1/docker/builds` says why builds made in the engine VM or by Podman are not listed.

- **Studio wires the catalog routes: machine sizes and device defaults, image build, stack-template detail and a role-aware housekeeping layer.**
  A new **Sizes and defaults** page (Platform, Storage and images; `/instance-types`) lists, saves, versions and deletes
  `/v1/instancetypes` and `/v1/preferences` with the daemon's own validation (name rule, vCPUs, 128 MiB minimum, ceilings not
  below the base values) shown before sending and its error text shown plainly after; deleting asks for the name to be typed,
  built-ins cannot be deleted. **Images, Build image** drives `POST /v1/images/build` (review of the exact request and of the
  commands that run as root in the image, then the result with an "Add to catalog" step; a pasted private key is refused).
  **Templates** can read the file (`GET /v1/stack-templates/{name}`) before starting, asks before it starts, and shows what
  `fluxctl` reported. The Home Self-test card shows the last result the daemon kept (`GET /v1/self-test`). Changing buttons are
  disabled with the reason on a read-only sign-in. Four more read-only probes join the Studio self-test. `POST /v1/support-bundle`
  from a username and password session now sends its CSRF token. `/v1/migration/receivers` is reclassified CLI-only with a
  written reason; `docs/studio-coverage.md` is regenerated (20 routes newly counted as wired, 4 reclassified).
- **Studio: agent sessions and sandboxes are now finished pages.** A session gets Files (browse, edit, save, delete with a
  typed name, ranged reads of big files with SHA-256), a Workbench (run a command with the 428 approve-and-run flow, git
  status/diff/log/commit/branch, chunked resumable uploads, preview URLs shown once, headless browser, environment probe, ssh
  and screen), History (rewind with pin, undo, branch and bisect; timeline; replay; promote with a plan), Access (tokens and
  secret grants, shown once and then masked) and Approvals. Sandboxes get dry run, changesets with side effects, baseline and
  changes, file read/write, access grants, runtime inspect, the warm pool and the host runtimes. A read-only sign-in sees
  everything with the changing buttons off and the reason shown. New command palette entries and two read-only self-test
  probes. Sandbox snapshot stays CLI-only.
- **Studio: per-machine admin tools in the Machine drawer.** New tabs (Resources, Guest tools, Snapshots and backups, Power and lifecycle,
  Security and access, Advanced), Import hibernated on Machines, volume and pool details, sandbox template build and branch export and
  import, all validated, role-aware and reachable from the command palette. About 100 more daemon routes are now used by the UI; the rest
  are classified with a reason in `docs/studio-coverage.md`.
- **Studio sign-in with a username and password, so other people can use it safely.** Add users with
  `fluxctl user add NAME --role admin|read-only` (also `list`, `remove`, `passwd`). The password comes from a hidden
  prompt or from stdin, never from an argument or the environment, and only its argon2id hash is stored (in
  `auth.users_file`, mode 0600, or inline as `[[auth.users]]`). Studio gets a new sign-in page (`/console/login.html`:
  username first, then the password slides in; light and dark; no web fonts or external requests). Behind it:
  `POST /v1/auth/login|logout`, `GET /v1/auth/session`, an `HttpOnly`, `SameSite=Strict` cookie (`Secure` when the daemon
  or a trusted proxy does TLS), a CSRF token for every changing request made with the cookie, idle (30 min) and absolute
  (12 h) expiry, server-side revocation (logout, removal or a new password ends the session within seconds), lockout per
  user name and per client address, the same answer and the same argon2 work for an unknown user as for a wrong password,
  and `auth.login_*` audit entries that never contain the password. Bearer tokens, OIDC and mTLS are unchanged.
- **First sign-in guidance, no default account.** There is no default user or password. The sign-in page has a collapsed
  "Need an account?" (the commands to create an account and reset a password, with copy buttons, the same text whether or not
  any user exists), and shows a setup panel instead of the form when password login is set up but there are no users yet.
  `fluxctl user add` prints where to sign in, `serve` logs a one-line hint, and `config check` reports an empty users file.
  See [public-access.md](docs/public-access.md#first-sign-in).
- **Safer exposure.** `fluxctl serve` refuses to start when `listen` is not loopback and there is no token, user or OIDC,
  and refuses to turn password login on when the daemon would serve plain HTTP beyond loopback unless `[tls]` is set or
  `auth.trusted_proxy = true` says a TLS proxy or gateway is in front. `fluxctl config check` reports both.
- **`fluxctl service expose gateway|proxy`** (and `service install --expose ...`) prints, and never applies,
  ready-to-review manifests: a Kubernetes Gateway API Gateway + HTTPRoute + Service + EndpointSlice to the node with the
  host firewall rule, or a Caddy and an nginx block with TLS. See [public-access.md](docs/public-access.md). Tested
  locally only: the generated text is unit-tested, and has not been applied to a live cluster, Caddy or nginx.
- **Fix: the Studio top-bar menus open reliably and close when they should.** They opened on hover and toggled on click, so a click on a menu that hover had just opened shut it (Machines and Platform looked dead), and a menu could stay open over the next page. Click or tap now toggles, hover (mouse only, delayed, no gap) is an extra, and a menu closes on any navigation, a press outside, Escape and when focus leaves. Added `aria-haspopup`, `aria-expanded`, arrow-key navigation and a roving tab stop. The fleet console shares the bar and gets the fix too.

- **Feature: Studio redesign (node).** Home gains a live dashboard (CPU, memory, disk and capacity rings, a fleet strip, memory and CPU charts, recent events) and a richer next best action (severity, why, the exact command, copy). Machines gets a table or card view, per-machine CPU, memory and network lines, and a detail drawer (Overview, Metrics, Network, Logs, Events). A running machine with no IP now says why (user-mode networking has no guest address) and shows its forwarded ports and ssh command. Network opens with a flow diagram. New: breadcrumb, connection pill with the daemon version, `?` keyboard shortcuts with `g` chords, palette actions with copy, grouped Platform menu, tooltips for jargon, light/dark parity with AA contrast, skeletons and empty-state illustrations. Charts are inline SVG with a table fallback; live data comes from `/v1/stats` and `/v1/host/history` through one shared poller that pauses in a hidden tab and backs off on errors (`usePoll` does the same). Where the daemon has no data, Studio says so instead of showing a number. A dev-only fixture server (`ui/dev/fixture/`) previews the UI with clearly labelled invented data. See docs/ui.md.

## Older releases

Notes for 0.4.35 and earlier are in this file's git history (`git log -p -- CHANGELOG.md`).
