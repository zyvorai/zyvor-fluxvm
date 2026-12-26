# Changelog

## Unreleased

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

## 0.4.35 (2026-12-16)

- **Fix: backend limits are refused when the VM is created, with a message that says what to use instead.** `qga.enabled` on the `flux-vm` or `firecracker` backend, and `network.mode=user` on either, used to be accepted and failed at launch (about 40 s later for the network, as a looping Error/Starting phase for the guest agent). Both are now rejected synchronously by `create`. The guest-agent refusal (also the error from `qga/*` calls such as `fsfreeze`) says the backend has no guest agent and points to `fluxctl exec` and the host cgroup freezer (`POST /v1/vms/{id}/freeze`). The network refusal names the supported modes. A tap whose bridge is missing (the default `vmbr0` on a host that only has `virbr0`) now fails with the config key to change (`default_bridge`) and the bridges that exist, instead of `ip ... Device does not exist`.

- **Feature: an unexpected VM process exit is now recorded.** When a hypervisor or VMM process is found dead without a stop request (for example `kill -9`), the daemon records a `vm.process-exited` event (with `exit_count` and `pid`) and keeps a persisted `exits` counter in the VM's supervisor state, whether or not a `run_strategy` is set. Before, only VMs with a strategy produced an event, so a restart by an outside controller left no trace.

- **Fix: a KVM-engine guest can now reach TCP services on the host (the sandbox egress broker, for one).** The namespace tap
  was given the guest's MAC, so the namespace bridge kept a permanent local entry for that address. A host service's
  reply reaches the guest straight over the host veth's on-link route, addressed to the guest's MAC, and the bridge
  handed it to the namespace instead of out the tap: the guest's SYN arrived, the SYN-ACK never did, and every
  connection to a host address timed out. The tap now gets a MAC derived from the VM id (like the bridge's, #1125) and
  the guest keeps its own. Firecracker guests already had distinct MACs, which is why only the KVM engine was hit.

- **Fix: the `SnapshotSave` deadline can no longer be shorter than the engine's RAM wait.** The deadline was capped at 900 s, but the hypervisor waits on the engine for 30 s plus 1 s per 16 MiB of RAM, so above about 13.9 GiB the client gave up while the hypervisor still waited with its state locked. The cap is now the larger of 900 s and the engine wait plus 60 s. Nothing changes below that size, and the QEMU, Cloud Hypervisor and Firecracker-crate waits are untouched.

- **Fix: a Firecracker VM no longer stays paused after a snapshot that timed out.** After a failed `SnapshotSave` (or `MigrateExport`) the hypervisor resumed the guest with the usual 10 s deadline and discarded the result. Firecracker handles API requests one at a time, so when `/snapshot/create` timed out client-side while RAM was still being written, the `PATCH /vm Resumed` queued behind the write, timed out too, and the VM stayed Paused while the scheduler was told only that the snapshot failed. The resume now waits as long as the snapshot did, and a failed resume is logged and returned in the error ("the VM may be paused") instead of dropped.

- **Fix: a disk copied from a read-only image is no longer read-only.** `clone_cow` (fork, snapshot restore, snapshot
  staging, data-disk attach and copy) gave the copy the source's mode, so a user-supplied 0444 data disk, or a snapshot
  of a 0444 disk, produced a copy the VMM could not open read-write ("Permission denied", or a disk that could not
  grow). The copy now also has the owner write bit; other bits are kept and the source is untouched.

- **Docs: a microVM sandbox template from an existing cloud/qcow2 disk.** New `docs/microvm-template-from-disk.md`: the agent build, image build, kernel, template spec and the permission pitfalls seen on a lab host, with verified and unverified steps marked.
- **Fix: a VM created from a read-only golden image is no longer read-only.** The disk clone is a plain `cp`, which
  gives the copy the source's mode, so a golden image at 0444 (which `scripts/setup-native-agent-template.sh` makes)
  produced a 0444 `root.raw` and Firecracker exited with "Unable to create the virtio block device ... Permission
  denied". `clone_for_vm` now adds the owner write bit to the copy; the golden image keeps its 0444.
- **Fix: a Firecracker snapshot of a larger guest no longer times out.** `/snapshot/create` and `/snapshot/load` got the
  same fixed 10 s as every other Firecracker API call, but writing a guest's RAM takes time that grows with its size: a
  2 GiB guest took 14.8 s on the lab host and the request failed with "Firecracker PUT /snapshot/create timed out"
  (hibernating a sandbox, a fork, a snapshot). Both now wait 30 s plus 1 s per 16 MiB of RAM, the wait the in-tree KVM
  engine already used (about 158 s for 2 GiB); every other call keeps 10 s. Seen live: a 512 MiB guest snapshotted and
  resumed before, a 2 GiB one only fails without this.
- **Fix: the namespace bridge no longer takes the guest's MAC.** The bridge in a sandbox's network namespace took the
  lowest MAC among its ports, so its own address varied from sandbox to sandbox. Pinning it to the guest's MAC (the
  first attempt at this) made it worse: a Linux bridge drops every frame whose source address is its own ("received
  packet on <port> with own address as source address"), which silenced the guest completely. On the lab host, with
  that change, 0 of 6 sandboxes became ready ("guest agent worker did not become ready before timeout"), against 18 of
  18 with the change below and every sandbox with the previous release. The bridge now gets a stable locally
  administered MAC derived from the VM id (`02:` plus five bytes of it), which is never the guest's. The earlier claim
  that about one sandbox in three lost its network was not reproduced on the lab host, so it is not fixed or measured
  here; if it shows up again, capture `bridge fdb show` and the bridge, veth and tap MACs inside the namespace.
- **Fix: the snapshot pre-copy no longer makes the RAM dump time out.** A live test of the pre-copy found "KVM snapshot
  timed out" on a quiet disk: the pre-copy left GBs of dirty pages that throttled the RAM dump past its fixed 30 s wait.
  The pre-copy is now synced before the guest is paused, and the wait scales with guest RAM (30 s + 1 s per 16 MiB).
  Measured pause: 2.5-3.1 s for a 1 GiB guest with a 4 GiB ext4 disk.
- **Improvement: a snapshot of an in-tree KVM guest on ext4 pauses the guest for much less.** Without reflinks the whole
  root disk used to be copied inside the pause window (77 s measured for a 4 GiB disk under write pressure). The disk is
  now copied before the pause while the guest runs, virtio-blk records the chunks written meanwhile, and only those
  are re-copied inside the pause. Reflink filesystems are unchanged; if tracking is not possible the old in-pause copy
  is used.

- **Fix: `fluxctl vm clone` of a flux-vm VM on the in-tree KVM engine works.** The clone's base was always written as a
  `.qcow2` file, which the native KVM engine refuses ("accepts only named .raw or .ext4 images"). A raw source disk now
  gets a raw `images/clones/<name>-<id>.raw` base; QEMU clones stay qcow2.

- **Fix: `fluxctl freeze` then `thaw` no longer kills a flux-vm VM's hypervisor.** The seccomp allowlist lacked
  `restart_syscall`, which the kernel uses to resume threads the cgroup freezer interrupted in futex/ppoll/epoll/sleep
  calls, so thaw ended in SIGSYS and a dead control socket.

- **Fix: in-tree KVM snapshots no longer time out or leave phantom tags on a busy disk.** The scheduler's wait for a
  snapshot now scales with guest RAM plus root disk size (floor 120 s, ceiling 900 s) instead of a fixed 45 s; the root
  image copy runs on a blocking thread, still inside the pause window. A snapshot tag directory without its `snap`
  metadata is no longer listed, a failed save removes its own directory, and the reconcile rollback waits while the
  hypervisor is still staging files for that tag. `snapshot-delete` still removes a leftover partial directory.

## 0.4.34 (2026-12-10)

- **Fix: forking a flux-vm VM on a per-VM-netns tap network works.** Every child failed with "netns networking requires
  an explicit MAC address" because fork cleared the child's MAC and the namespace setup refuses a tap without one. A
  child in its own namespace now keeps its parent's MAC (the guest NIC's MAC is part of the snapshot, and each child has
  its own namespace); a tap on a shared host bridge still gets none.
- **Fix: deleting a fork child no longer leaves its `dnsmasq` running.** A child's network is prepared twice (to name
  the tap, then at restore); the second preparation removed the namespace handle but not the DHCP server inside it, and
  overwrote the pidfile, so the first server could never be found again. Preparing a namespace now stops the server it
  already had.
- **Fix: the daemon can signal a VM's hypervisor under its AppArmor profile, and a dead Firecracker guest is reported
  as stopped** instead of running.
- **Fix: clearer errors** for an exec on a VM with no guest agent, for a restore and for a stack restart, and a removed
  volume's backup schedule is dropped with it.
- **`scripts/install-oci-boot.sh`** lets a Mac fetch the `oci-kernel` and `oci-initrd` that OCI boot needs.

## 0.4.33 (2026-12-08)

- **Fix, serious: a QEMU VM with a data disk boots again after a stop and start.** The firmware tried the data disk first, so the VM showed `running` but never booted. With data disks present the root disk now gets `bootindex=0`.


- **Fix, serious: a VM's memory is now charged to its own cgroup.** The VMM was started in the daemon's cgroup and moved into `fluxvm.slice/{id}.scope` afterwards, and cgroup v2 does not move charges. After a snapshot restore nearly all guest memory was loaded before the move: `GET /v1/vms/{id}/stats` showed a few MiB, `memory.max` did not cover it, and it counted against `fluxvm.service`. The VMM now joins the scope before it executes, on every launch path. **A VM that is already running keeps its old charges until it is stopped and started.** With `[policy] memory_max_equals_guest = true`, the limit (guest size, nothing extra for the VMM) now also covers restored memory, so a restore that used to fit only because it was not counted can now swap or be OOM-killed.

- **Fix: a `firecracker` or `flux-vm` create with no guest kernel is refused at once**, before the image is fetched, converted or copied, saying what is missing. It used to fail only at launch, after the disk was ready, which on a slow host was after the client had given up. `GET /v1/runtime/capabilities` and `/readyz` now list `backends` with `available` and a `reason`.
- **`scripts/install-guest-kernel.sh`** installs a Firecracker CI `vmlinux` (5.10.225) under `/var/lib/fluxvm/kernels/`, verified against a pinned SHA-256. `bootstrap-host.sh` and `deploy-remote.sh` run it. It does not edit `/etc/fluxvm.toml`: set `firecracker_kernel` yourself (this also makes `backend: "auto"` pick Firecracker).

- **Fix, serious: a create slower than the client's timeout can now finish.** It ran inside the request, so a client that gave up cancelled it, reconcile rolled it back, and the retry started over. `POST /v1/vms`, `POST /v1/sandboxes`, `vm-templates/{name}/instantiate`, `start` and `DELETE /v1/vms/{id}` now run to completion when the client disconnects. While it runs the VM is listed as `creating`. `fork`, `clone` and hot-add still stop with the client.
- **`?unique_name=true` on `POST /v1/vms` and `POST /v1/sandboxes`** answers 409 while a flagged create of that name runs or a VM of that name exists in the tenant, so a retry cannot make a second VM.
- **Fix: a VM can be deleted while it is being created.** The delete waits for the create, which gives up at its next step. A create also holds the VM's lifecycle lock, so reconcile no longer removes one that is still running after 5 minutes.
- **Fix, serious: a start that raced a restore could leave a running VM with no control socket.** A plain `start` arriving while `start-from-snapshot` was still loading saw the record `stopped`, launched a second QEMU, and removed the first one's QMP socket; the restore then reported success. Start, stop, restart, kill, pause, resume, hibernate, delete and the restores of one VM now run one at a time (a lock file under `<state_dir>/vm-locks/`, shared with `fluxctl`). `start` and `restart` answer 409 while a restore or start-from-snapshot runs; the others wait. A QEMU VM is never launched, and no socket or network is touched, while another QEMU listens on its control socket (409). A start or restore whose QEMU does not answer on its control socket now fails, ends that QEMU and, for a restore, puts the disks back. A client that restores with separate `stop` and `start-from-snapshot` calls still has a gap between them that FluxVM cannot recognise: a `start` there boots the VM, and `start-from-snapshot` then answers 409.
- **Fix: the temporary `fluxvm-before-restore-*` snapshot is no longer listed as a checkpoint**, and the prefix is reserved. One that cannot be removed after a successful restore is removed at the VM's next start. One left by a failed or interrupted restore is kept, as it may hold the only copy of the disks.

## 0.4.32 (2026-12-08)

- **Fix, serious: `fluxctl kube down --purge` no longer deletes `~/.kube/config`.** A kubeconfig with no clusters, users or contexts was removed, with its comments and preferences, even if FluxVM never added anything to it; one holding other clusters was rewritten, dropping comments. It is now left byte for byte unless this cluster is in it, and is never deleted.

- **Fix, serious: a snapshot or restore is no longer abandoned when the client disconnects.** It ran inside the request, so a client or relay timeout dropped it half way. A QEMU `savevm` carried on, but its device record was never written (such a snapshot may not restore, in particular after a hot-add). For the other backends the next reconcile also deleted the new snapshot's directory while it could still be being written. Snapshot, restore, start-from-snapshot and restore-backup now run in their own tasks, and recovery leaves a VM alone while one runs. A QEMU snapshot cut off this way by an earlier release has no `<workspace>/snapshot-devices/<tag>.json`; take it again.
- **Snapshots and restores can be polled.** `GET /v1/vms/{id}/operations` lists them with their state, and `"async": true` on `snapshot`, `restore` and `start-from-snapshot` answers 202 at once. A second one on the same tag, a second restore, or deleting that tag while one runs now answers 409.
- **Fix: the first QEMU snapshot after a restore is no longer slow when the VM was restarted in between.** The disk keeps sharing the restored snapshot's saved memory across restarts, and only a boot with `-loadvm` ran with lazy refcounts, so a later `savevm` flushed the disk about once per 64 KiB, with the guest paused for minutes. Every boot of a qcow2 root that has internal snapshots now uses lazy refcounts. A VM already running needs one restart.
- **Fix, serious: a failed QEMU snapshot restore no longer discards what was written since the snapshot.** QEMU reverts the disks before it loads the rest of the saved state, so a restore that failed there left the VM stopped on the old disk. FluxVM now saves the disks first, puts them back when the restore fails, and leaves the VM `stopped`.
- **Fix: a snapshot taken after a vCPU or memory hot-add can be restored.** `start-from-snapshot` booted only the created size and QEMU failed with `Unknown section or instance 'apic' 1`. Each snapshot now records its devices (`<workspace>/snapshot-devices/<tag>.json`), and a restore recreates hot-added vCPUs and memory, keeps NIC and SCSI disk addresses, and runs the same machine type.
- **A QEMU snapshot that cannot load is refused up front**, before anything changes and while the VM still runs (`POST /v1/vms/{id}/restore` answers 409 with the reason): data disks or NICs added or removed since it was taken, or, for a snapshot from an earlier release, vCPUs or memory it holds that the VM does not boot with. A missing tag is now 404. A snapshot of a VM with a hot-added virtiofs share is refused when it is taken.

- **Fix: a live backup no longer saves the guest's memory.** It ran `savevm` and then copied only the disks, pausing the guest while the memory was written. It now takes a disk-only snapshot of the disks it copies, without pausing the guest.
- **Fix: the first checkpoint after a checkpoint restore no longer takes minutes.** After `-loadvm` the next `savevm` flushed the disk once or twice for every 64 KiB of saved memory (about 4 minutes for 400 MiB on one KVM host, with the guest paused; backups did this too). A restored QEMU VM's local qcow2 root now runs with `lazy-refcounts=on`. A VM restored and then cold-started before its next checkpoint still pays this once.
- **Fix: a backup finishes its cleanup when the client disconnects.** Closing `POST /v1/vms/{id}/backup` part way could leave the guest filesystems frozen or the `backup-*` snapshot on the disk.

- **Changed: `fluxctl create`, `vm clone` and `vm-template create` refuse a name another VM has.** Two VMs with one name could then only be told apart by id. `create --allow-duplicate-name` keeps the old behaviour; the REST API, pools and sandboxes are unchanged.
- **Fix: `diagnose` and network flows on a user-mode or no-network VM say why.** They reported that an eBPF map was not pinned.
- **Fix: a package installed in your home folder finds its own eBPF objects when run with `sudo`.** When `/usr/lib/fluxvm/bpf` has no copy, the objects in the package's `lib/bpf` are used.
- **Tests: a release no longer fails on "Text file busy"** from a stand-in script another test thread held open.

- **Fix, serious: restarting `fluxvm.service` no longer cuts running QEMU VMs off from FluxVM.** The unit keeps VMs running across a stop or restart (`KillMode=process`) but let systemd delete `/run/fluxvm` with it, including each VM's QMP socket `/run/fluxvm/qmp/<id>.sock`. After any restart (an upgrade, `unattended-upgrades`) pause, shutdown, hot-add, snapshots, migration, hibernation, user-NAT packet capture and crash detection failed on VMs started before it, usually as a QMP timeout, and `stop` powered them off without asking the guest. The unit now sets `RuntimeDirectoryPreserve=yes` (`fluxvm-afxdp` and `fluxvm-quiclb` too). **Action needed:** install the new unit file and run `systemctl daemon-reload` before the next restart; replacing only the binary is not enough. VMs that already lost their socket stay uncontrollable until power-cycled: shut the guest down from inside, then `fluxctl start <id>` (`fluxctl restart <id>` powers it off without a clean shutdown).
- **A missing QMP socket is reported instead of timing out.** Commands to such a VM fail at once and say to power-cycle it, and reconcile puts the same text in the VM's `error` field, so `list` and `get` show which VMs are affected.
- **Fix: a snapshot or live backup of an unresponsive QEMU fails sooner, with a clear error.** After QEMU missed the `stop` or `savevm` deadline the request still waited as long again to resume the VM (about 25 minutes in all for a 1 GiB guest). It now answers at the first missed deadline (10 s for `stop`, 10 minutes plus 1 s per 8 MiB of memory for `savevm`) and resumes the VM in the background. A failed live backup no longer leaves an empty backup directory.
- **Security, behaviour change: a bare image name is never opened as a file.** An `image` without a `/` that matched no catalog entry or built-in image was opened relative to the daemon's working directory. Create now refuses it. To boot a file there, write its path (`./disk.qcow2`). Ceph RBD references are unaffected.
- **Security: Windows firewall rule names are validated.** `qga` firewall open and close put the name, and the protocol, into a PowerShell command unescaped, so a quote ran further commands in the guest and `*` on close matched every rule; `build-image` let `|` add registry rule fields. Names are now limited to ASCII letters, digits, spaces and `._-()/:+#,` (1-128), and the protocol to `tcp` or `udp`. A rule with another name has to be managed with `qga powershell`.

- **Fix: packet capture works on QEMU VMs with user-mode (NAT) networking.** `POST /v1/vms/{id}/network/capture` refused them because they have no host interface. FluxVM now records their primary NIC with QEMU's `filter-dump` object over QMP, behind the same start, list and download calls; a `filter` is applied afterwards with `tcpdump`.
- **`GET /v1/vms/{id}/network/capture` reports `support`:** whether a capture would be accepted, how it is taken, whether a filter is allowed, and otherwise why not. Refusals (`network.mode=none`, a VM that is not running, another backend, a tap that is not attached) name the reason.
- **Fix: capture files expire.** `expiresAt` was stored and ignored, so pcaps stayed until 16 newer captures or VM deletion. They are now deleted at `expiresAt` (at least 5 minutes after the window, at most 15 minutes after the start), including ones left from earlier releases.
- **Security: capture files are private.** pcaps and their directories were created with default permissions (readable by other local users where the state directory is); they are now 0600 and 0700.
- **Fix: deleting a VM during a capture no longer recreates its network-edge state file.**

## 0.4.31 (2026-12-08)

- **Fix: `kube cluster token rotate` names the right flag.** With neither flag it asked for `--server`, which here is the global daemon URL; it now says `--server-secret`.
- **Fix: `fluxctl ssh VM -- command` no longer forces a terminal.** In a script its output ended in CRLF, stderr arrived on stdout, and a job started in the background died with the session. A terminal is now used only for a shell, or when you run the command from a terminal.
- **Fix: `kube wake` (and `up`, `status`, `doctor`) remember `--api-port`.** A cluster made with `--api-port 16443` was woken on 6443, which fails when another cluster holds it. The port is read from the cluster's kubeconfig.
- **Fix: `kube expose` installs Envoy Gateway on a `kube up` cluster.** It called the installer for `kube cluster` clusters and failed with "no apple k3s cluster named ...".
- **Fix: the hints `kube run` prints now work.** It said "see it with `fluxctl kube apps --cluster q1`", but `kube apps` and `kube forward` took `--name` for the cluster and refused `--cluster` ("unexpected argument"); `kube forward web` without a cluster acted on the default cluster, not the one the app runs on. `--cluster` is now the same flag as `--name` on every `kube` command that takes cluster options, and the hints carry it. Found on a clean Ubuntu 26.04 host.
- **Fix: `kube doctor` no longer says "Certificates: no certificates found" on a healthy cluster.** The check listed k3s's TLS directory (`drwx------ root`) with a glob in the ssh user's shell, which never expands there, so it found nothing and warned. It now lists the directory with `sudo find`. Found on a clean Ubuntu 26.04 host.
- **Fix: a VM made from a template takes its own name as hostname.** `vm-template create t1 v2` booted a guest that called itself `v1`, the name of the VM the template was saved from. A cloud-init hostname that only repeated that name now follows the new one; a hostname you chose is kept. `vm clone` uses the same rule, which also covers names such as `My_VM`.
- **Fix: `fluxctl doctor` no longer says to run `--runtime container`.** That is a flag, not a command; the whole advice is shown instead.

## 0.4.30 (2026-12-07)

- **CI on main is green again.** Three `create` tests followed the host OS and failed on Linux (from #1056), and `Cargo.lock` recorded an older `guestkit` than the one CI builds with, so every `--locked` step failed (from #1052). No change to the shipped behaviour.

- **Security: `serde_json` 1.0.154 → 1.0.157**, for RUSTSEC-2026-0649 (deserializing `RawValue` from a map skips JSON validation) and RUSTSEC-2026-0650 (parsing a `Value` from untrusted input can overflow the stack). Lockfile only.

- **Fix: `fluxctl create --image NAME --name NAME` works on Linux.** Without `--spec` it always built a `vz` (Apple) request, so on Linux it made a VM record that could only fail and stayed in `list` as a failed VM. Off a Mac it now lets the daemon pick the backend (QEMU), with user-mode networking and the loopback SSH forward that `fluxctl run` also adds; Apple-only flags without `--spec` are refused (#1056).
- **Fix: `vm-template create` no longer fails while the VM the template came from is running.** The new VM asked for the same host ports as the source ("Could not set up host forwarding rule"). Each forward now moves to a free host port of its own, as for `vm clone` (#1057).
- **`exec`, `ping` and the file copies say what to do on a VM without the guest agent.** The message now adds that the stock images do not carry it, that `fluxctl ssh` works without it, and points to docs/guest-images.md. A missing `virtiofsd` on the in-tree hypervisor path now says how to install it (#1058).

## 0.4.29 (2026-12-07)

- **`fluxctl gateway expose` (and `kube expose`) uses Setura on a cluster that has it, and installs nothing.** It only knew Envoy Gateway, so on a Kubeza cluster it offered to install a second gateway controller next to Zyvor's own. Now, when the cluster has a GatewayClass served by `zyvor.dev/setura-gateway`, it creates a Gateway and an HTTPRoute of that class and forwards to Setura's Service. Several services share port 80, each on its own host. Other clusters behave as before. Tested on a Kubeza cluster: two services answered on their own `*.localhost` hosts, an unknown host returned 404, and `unexpose` removed both.

- **Fix: `fluxctl doctor` no longer says "FluxVM is not running" about a daemon that is running.** A daemon that answers `/healthz` but not `/readyz` (a user install has no eBPF network-policy object, so `/readyz` is 503) was reported as the check "daemon", which health classes as DAEMON_DOWN, and a newcomer was told to start a daemon that was already up. It is now the check "readiness", worded "FluxVM is running on HOST but reports it is not fully ready", with `curl http://LISTEN/readyz` as the way to see what is missing. The stale "0.4.4 answered 503 on a Mac" advice is gone.
- **`fluxctl quickstart --api-port PORT`, and a failure message that fits.** `quickstart` could not pass `--api-port` to `kube up`, so on a host where 6443 is taken it had no way forward, and its failure text ("run `fluxctl quickstart` again, it picks up where it stopped") could not help. It now takes `--api-port`, and the failure text names the port fix first.

- **`kube lan forward`, `kube share` and `kube host` say they are Mac-only on Linux.** They read the Mac's own network (`ifconfig`, `scutil`, `ipconfig`, Bonjour), so on Linux `kube lan forward` failed with "running ifconfig: No such file or directory". They now stop at once and say what is true: the API is on 127.0.0.1 only there, and an SSH tunnel or `--tls-san` is the way to reach it from another machine. Found on a clean Ubuntu 26.04 host.

## 0.4.28 (2026-12-07)

- `fluxctl kube up` now checks its ports first. If another program holds the API port (or a `--publish` port), it stops at once with the fix (`--api-port`), before creating the VM or touching `~/.kube/config`. Before, the check ran at the last step, after minutes of work and a kubectl context pointing at the wrong cluster.
- **Fix: three `fluxctl doctor` messages that sent a newcomer nowhere.** (1) "Other host setup … (and 5 more)" said "see the failing checks above" although the summary lists none: it now says to run `fluxctl doctor --host-only`. (2) A Linux machine with no FluxVM systemd service (a user install) was told to run `sudo systemctl start fluxvm`: it is now told to run `fluxctl quickstart` or `fluxctl serve`; with the service installed the command stays. (3) Failures of the container-only checks (`rootless`, `launcher`, `runtime=container`) turned the whole host red although VMs and Kubernetes do not need them: they are now warnings that say so. Found on a clean Ubuntu 26.04 host.

- **Fix: `kube up` (and `run`) no longer print a screenful of `kex_exchange_identification` errors while the guest boots.** `wait_ssh` let ssh write its complaint to the terminal on every failed try, but a forwarded port accepts connections before sshd runs, so a Linux first boot printed dozens of "Connection reset by peer" lines. The messages are now kept, and the last one is named if ssh never comes up.


- **Fix: `fluxctl serve` as a normal user says which directory it cannot create.** The defaults (`state_dir`, `run_dir` = `/run/fluxvm`) belong to root, and the daemon died with only "Permission denied (os error 13)". The error now names the directory and the two ways out (run as root, or a config with directories you own). Found on a clean Linux host.

- **Fix: `kube up` no longer reports success when its API port belongs to another program.** `ensure_forward` took "something answers on the port" as proof its own SSH forward worked. With another cluster on 127.0.0.1:6443 the forward died, `kube up` printed "forwarding the API server to 127.0.0.1:6443" and wrote a kubeconfig for the wrong cluster. It now refuses up front, naming the port and `--api-port`, checks the `--publish` ports the same way, and fails if its forwarder exits before the port answers. Found on a clean Linux host that already ran a k3s.



- **Fix: `kube cluster doctor` said the kubeconfig was missing after `create --kubeconfig PATH`.** It only looked at the default `~/.kube/fluxvm-apple-NAME.yaml`. The journal now remembers the path `create` wrote to, and `doctor` checks it too. Found while testing a Kubeza cluster end to end.

- **`fluxctl kube cluster publish NAME [HOST[:GUEST]...]`.** Publishes ports of a `kube cluster` server on the Mac's 127.0.0.1 (default `8080:80`, the Kubeza Setura gateway), in the foreground, loopback only. Before this a Kubeza cluster's gateway was reachable only at the VM's own changing address. Tested on a real Kubeza 1.0.0 cluster: a routed host answered 200, an unknown host 404.


- **`fluxctl quickstart`.** One command from a fresh install to a Kubernetes cluster: it checks the computer (Apple silicon Mac, or Linux with `/dev/kvm`), starts the daemon if nothing answers, runs `fluxctl kube up`, and prints what to type next. Safe to run again; `--dry-run` shows the steps and changes nothing. It adds no new machinery: it runs `serve` and `kube up`.

- **MCP Registry package.** `server.json` and `Dockerfile.mcp` package `fluxctl mcp serve` as the OCI/stdio server
  `io.github.zyvorai/fluxvm` (read-only by default; `FLUXVM_URL`, `FLUXVM_TOKEN`). `publish-mcp.yml` is manual-only
  (`workflow_dispatch`, `dry_run` on by default): no tag publishes anything. See `docs/mcp.md`.

- **Three more Prometheus alerts for Macs and Apple k3s.** `FluxvmMacTemplateStoreGrowing` (over 50 GiB gained in a day), `FluxvmMacInstancesUnknownState` (instances in a state this `fluxctl` does not know, so the daemon is newer) and `FluxvmKubeAppleServerQuorumRisk` (two or more of 3 or more k3s servers down), taking `deploy/prometheus/fluxvm-mac-alerts.yaml` to 15 rules. Found while comparing the unmerged `feat/mac-fleet-ops` branch (kept as `archive/mac-fleet-ops`) with `main`; everything else in that branch is already on `main`. The file passes `promtool check rules`; the new expressions were not evaluated against live metrics.

- **`fluxctl mac supervise --restart-unhealthy`.** The supervisor already ran healthchecks and recorded the result; with this flag it also restarts a running instance whose check turned `unhealthy`, when the instance's `--restart` policy is not `no`. Restarts back off like crash restarts (5 s doubling to 5 min, reset when the instance is healthy again), the health state starts over at `starting`, and `supervise --install` carries the flag into the LaunchAgent. Found while comparing the unmerged `feat/mac-docker-more` branch (kept as `archive/mac-docker-more`) with `main`; the rest of that branch is already on `main`. Unit-tested with a fake host, **not run against a real daemon or macOS VM** ([docs/macos-containers.md](docs/macos-containers.md)).

- **`fluxctl apple status` and `fluxctl mac-fleet init`.** `apple status` is one screen with this Mac's health, macOS instances (n of 2), templates, k3s clusters, the fleet and the next steps (`--json`); `apple quickstart` and `apple cheatsheet` run the `mac` commands of the same names. `mac-fleet init` writes `fleet.yaml` from the Macs you name, from `~/.ssh/config` (`--from-ssh-config`) or by asking on a terminal; it parses the text with the real inventory parser first and never writes a token. `fluxctl explain` also knows `MAC_SSH_HOSTKEY_UNKNOWN`, `MAC_SSH_KEY_REFUSED` and `KUBE_APPLE_NO_CLUSTER`. Ported from the unmerged `feat/mac-ux` branch (kept as `archive/mac-ux`); unit-tested with a fake command runner and a fake person, **not run against a real daemon, macOS guest, k3s cluster or fleet** ([docs/mac-ux.md](docs/mac-ux.md)).

- **The daemon no longer aborts with a stack overflow when creating an agent session.** Runtime worker threads now have 8 MiB stacks instead of the 2 MiB default (seen with `scripts/vz-rewind-live-test.sh` on a debug build).

- **Studio and image import on a Mac.** Studio now recognises a Mac daemon (it lists the Linux backends too, so Studio took every Mac for Linux). The machine Network tab and the Host hibernation card no longer call Linux-only routes there, and the SSH keys card shows only for machines with the QEMU guest agent. `POST /v1/images/import` clones a raw disk with `cp -c` on macOS and skips the Linux-only boot repair with a warning instead of failing. `scripts/oci-udp-ports-live-test.sh` and `scripts/test-direct-datapath.sh` parse under bash 3.2, and three broken doc links are fixed. The Machines page has its own icon.

## 0.4.27 (2026-12-06)

- **Cloud Hypervisor v55: `create` works again, and snapshots fail cleanly.** FluxVM built `--disk path=...` without `image_type`, which v55 refuses (`Image type required for disk`), so every Cloud Hypervisor create failed; the root disk and the cloud-init seed now name their format (`image_type=raw`, or `qcow2` when the disk is one). The parameter exists since Cloud Hypervisor v51; v53 is the oldest release FluxVM documents. A snapshot now checks for `ch-remote` first (a separate download from `cloud-hypervisor`, installed by `scripts/install-cloud-hypervisor.sh`) and says so, and a failed snapshot no longer leaves an empty tag (size 0) in `snapshot-list`. A **paused** VM can be snapshotted (it failed with `InvalidStateTransition(Paused, Paused)`) and stays paused.
- **A virtual network uplink no longer keeps its program after the last network is removed when TCX is not in use.** Without the `fluxvm-tcx` helper or on a kernel without TCX, the uplink program goes on through legacy clsact/tc, which has no pinned link; the release step only looked for pinned links, so the tc filter stayed on the uplink interface (and kept translating floating-IP and SNAT traffic) after `vnet` removal. The attachment is now recorded under `state_dir/vnet/uplinks/` and released with the last network that names the interface.
- **`fluxctl ssh` and `run` find the key FluxVM put in the guest when `HOME` is not your home folder.** OpenSSH reads `~/.ssh` from the password database, not from `$HOME`, so under a private `HOME` (a test, `sudo -E`, a service) `create --image debian-13` injected the key from `$HOME/.ssh` but `ssh` offered the real home's keys and failed with `Permission denied (publickey)`. They now pass `-i` for that key whenever the two differ; nothing changes when `HOME` is your home. A missing VM still answers 400 `VM not found` (documented in `docs/vm-edge-contract.md`, and matched by the kube and docker clients), so that is unchanged.

- **`kube cluster persist cycle` brings the API tunnel back.** The cycle stops the tunnel together with the VMs and left it down, so the next `kubectl` failed with connection refused. A tunnel that was up before the cycle is started again.
- **Security, behaviour change: VM records are shown without the guest agent token.** `GET /v1/vms`, `GET /v1/vms/{id}` and every other API answer holding a record, for every role including `read-only`, and `fluxctl list`, `get`, `create` and the other commands that print one, included `request.agent.token`, which is what the guest agent accepts as proof of authority; on a vz guest it could also appear in `request.cloud_init.write_files`. Both are now removed. An **admin** client that needs it sends `X-Fluxvm-Include: agent-token`; the containerd shim does, so **upgrade the shim together with the daemon** (an older shim cannot reach its guests through a new daemon). Other integrations that read the token from the API, such as a migration orchestrator that builds a receiver from the source's record, need the header too. **Tokens that were visible to read-only API tokens, or in pasted output, should be considered disclosed:** recreate those VMs.
- **`fluxctl branch show|start|delete|diff|export` take a branch name or id prefix**, not only the full UUID (they failed with a UUID parse error). A name shared by branches of two VMs, or an ambiguous prefix, is refused with nothing changed. **`fluxctl agent get` and `agent rm` take a unique id prefix** (at least 4 characters); agent sessions have no names, and an unknown argument now says so instead of reporting a UUID parse error. The other `agent` subcommands still need the full id.
- **Security: with `--server`, a VM name or ID prefix is looked up on that server.** It was looked up in the local state directory (of the config file), because names were resolved while the command line was parsed, before the server was asked. A name that exists only on the server failed as unknown, and a name or prefix that also existed locally resolved to the **local** VM's ID, which was then sent to the server: a command such as `delete` could act on whichever VM had that ID there (after a migration or a copied state directory, one that exists). Names are now resolved on the daemon of `--server`, `--context` or the current context, and local state is never used instead: if the daemon cannot be asked, the command fails. Without a server, `--state-dir` and `FLUXVM_STATE_DIR` are now honoured too (only the config file's `state_dir` was read). An unreadable `vms.json` is reported instead of looking like an empty one.
- **Behaviour change: `fluxctl ssh` exits with the remote command's status**, as `--help` and the troubleshooting guide said it did. It exited 1 for every failure and printed `Error: ssh exited with exit status: N`. It now exits with that status (255 when `ssh` itself failed, with ssh's own message) and prints nothing of its own.
- **`fluxctl ssh` refuses a VM that cannot answer.** To a paused VM it hung, and for a stopped one it timed out against the last address; it now says that the VM is paused, stopped, failed or still being created and which command brings it back. **New `fluxctl wait <vm> --for ip`** waits for a running VM with an address `ssh` can use: `--for running` (unchanged) is reached as soon as the VMM runs, which after a restart is before the guest has reported its address.
- **`fluxctl status` no longer says `FluxVM: OK` when no daemon is running.** The row only repeated the `listen` address from the config. It now asks the daemon (`GET /healthz`, 2 s) and shows `OK`, `daemon not running` or `unhealthy`. With TLS only the TCP connection is checked, and the row says so. The exit status is unchanged: it is still 1 only when a VM is in the `Failed` state.
- **`fluxctl vm-spec check` accepts image names.** It warned that a built-in image (`debian-13`) or a catalog entry "does not exist on this machine", which failed `--strict` on a spec the daemon takes. Catalog names come from the catalog of `--config` / `FLUXVM_CONFIG`.
- **`fluxctl config check` no longer fails on a catalog that has not been created yet.** A `catalog.path` with no file is now a warning, not an error: the daemon reads it as an empty catalog and `fluxctl catalog add` creates it.
- **A `fluxctl mac` command that needs a daemon says how to name this Mac's.** Every one of them (`mac volume inspect`, say) answered "`fluxctl mac run/ps/rm/exec` need the daemon". The message now gives the `--server` URL of the configured `listen` address.
- **`fluxctl up --help` says that `--yes`, `--dry-run` and `--json` are refused with a stack.** They are only for the new-user setup; the help did not say so on the flags.
- **`fluxctl copy-to --mode` and `sandbox fs-write --mode` are octal.** They were read as decimal: `--mode 600` gave the guest file mode `1130` and `--mode 644` gave `1204`, and `copy-from` then gave the host copy those bits, which could leave it unreadable. `600`, `0600` and `0o600` now all mean `rw-------`, as `agent put --mode` already did. **Behaviour change:** a script that passed the decimal value on purpose (`--mode 384`) must pass the octal one (`600`). Files already written this way keep their mode: fix them with `chmod`. The REST `mode` field is unchanged (a JSON number holding the bits, `420` for `0644`).
- **Shared folders work on Ubuntu without configuration.** `virtiofsd_binary` defaults to `virtiofsd` on `PATH`, but Debian, Ubuntu and Fedora install it as `/usr/libexec/virtiofsd` (Arch as `/usr/lib/virtiofsd`), so every create with `shared_folders` failed. When the default name is not on `PATH`, those two places are now used. A `virtiofsd_binary` you set is used as written.
- **A `state_dir` too long for Unix sockets is refused up front.** A VM's sockets live in `state_dir/instances/<id>/` and a Unix socket path holds 107 bytes on Linux, so with a `state_dir` of more than 48 bytes QEMU exited at once. `create` and `start` now fail before anything is allocated, naming the socket and how many bytes to drop (the limit depends on the backend and on the VM's shares; a long `run_dir` is refused for QEMU too), and `fluxctl config check` warns.

- **A QEMU or Cloud Hypervisor VM is no longer reported as created when the VMM has already exited.** `create` and `start` returned success as soon as the process was spawned, so a host port that was already in use, a socket path that was too long or a bad kernel left a `running` VM with a dead pid, which `get` kept showing. FluxVM now waits for QEMU to answer on QMP, and for Cloud Hypervisor to report the VM as running. If the process exits, or does not get there within 120 seconds (600 when loading a snapshot), the operation fails with the last lines of the VM's log, and the process, its `virtiofsd` and `swtpm` and the network are removed. A failed `flux-vm` boot now quotes the log too, and ends the Firecracker under its hypervisor. A VMM that dies after a successful start is still only noticed by the daemon.
- **Behaviour change: `start-from-snapshot` refuses a running or paused VM.** It returned success for a running QEMU, Cloud Hypervisor, Firecracker or `flux-vm` VM and restored nothing, with any tag name. It now fails (HTTP 409) and says to stop the VM first. `start` of a **paused** VM is refused too (resume it): it launched a second VMM over the first, replaced the recorded pid and left the paused VMM running, even after `delete`.
- **A snapshot or live backup on a slow disk no longer leaves the VM paused.** QEMU gets `stop`, `savevm`, `cont`; `savevm` was given 120 seconds and `cont` 10, but QEMU answers nothing until `savevm` is done, so when the save ran long the resume timed out too and the VM stayed paused. Saving the memory now gets 10 minutes plus a second for every 8 MiB of guest memory (Cloud Hypervisor and Firecracker had 10 seconds or little more), the resume waits for a VMM that is still busy, a `stop` that timed out is undone, and QEMU's snapshot goes on to resume the VM when the API client gives up. A failed live backup removes its temporary snapshot, and a `savevm` that QEMU reports as failed (a full disk, for example) is no longer taken for success.
- **A clone gets host ports of its own.** `clone-vm` / `vm clone` (and `POST /v1/vms/{id}/clone`) copied the source's port forwards, and the clone is started, so it held the source's host ports: the source then failed to start with `Address already in use`. Every forward of a clone (`network.forwards` and `apple.usernet.port_forwards`) now moves to the first host port above the source's that no VM definition asks for and nothing listens on; the clone's record names the new ports. **Behaviour change:** a clone is no longer reachable on the source's ports.
- **`install.sh --server` and `--join` no longer report Ready over a dead daemon, and the printed join command works.** The installer now waits for the local daemon to answer `/healthz` before saying that the server or node is Ready, and fails with the log command otherwise (it printed "FluxVM server is Ready" while `fluxvm.service` was restart-looping). The join command it prints now pins the server's release with `--version` (without it a pre-release server could not be joined), and no longer reads a `join.token` file that does not exist on the joining machine. On a Debian or Ubuntu machine with no package lists yet (a fresh cloud image) it runs `apt-get update` once instead of failing with "Unable to locate package".
- **`kube cluster snapshot restore --rejoin-servers` works on a three-server cluster.** It ran a bare `k3s server --cluster-reset`, so etcd came back on the guest's NAT address and the restore failed with `cred/passwd newer than datastore`. The reset now uses the arguments of the server's own unit (without `--server` and `--cluster-init`), and the servers that rejoin are repointed at the server the snapshot was restored on, so a unit that named the old or a removed server, or that was the `--cluster-init` first server, no longer matters.
- **Zyvor Kubeza is an opt-in distribution: `kube cluster create --distro kubeza --kubeza-bundle DIR`.** It installs Kubeza 1.0.0 (pinned K3s plus the Setura gateway) offline from the unpacked release bundle, with `zkube` checked against a pinned SHA-256 on the host and in the guest; `--servers 3` and `join` (agents) work. k3s stays the default. `upgrade`, `token rotate`, platform changes, multi-server snapshot restore and cross-Mac join are refused for such clusters ([apple-k3s.md](docs/apple-k3s.md)).
- **New [cluster guide](docs/cluster-guide.md):** worked layouts for 1, 4 and 10 Mac minis and for Linux hosts, day-two operations, and a table of what was tested and how. The cluster quickstart and the two-Mac tutorial no longer promise steps that do not work.
- **Security: `--help` no longer prints secrets from the environment.** With the variable set, `--help` showed its value in `[env: NAME=value]`: `FLUXVM_AGENT_TOKEN` (`fluxvm-agent central`, `node`, `sim-node`, `sim-fleet` and `fluxctl fleet`), `FLUXVM_AGENT_JOIN_TOKEN`, `FLUXVM_AGENT_HA_REDIS` (a Redis URL may hold a password), `FLUXVM_SIGNUP_MAIL_WEBHOOK` and `FLUXVM_TOKEN` (`fluxctl metrics` and `quota`). Help now names the variable only. **If help output with such a value was pasted into an issue, chat or CI log, rotate that secret.** A test in each program with environment-backed flags fails when a new one is neither hidden nor listed as public.

- **`scripts/test-crash-recovery.sh` keeps its eBPF state to itself.** Its daemon used the default pin and metadata directories, so on a host with a running `fluxvm` service each daemon removed the eBPF state of the other's VMs as orphans (seen: a create in the test failing with `can't pin BPF object`). It now uses its own and removes the pins when it ends.

- **`fluxvm.service` starts on a fresh Linux host.** It failed with `status=226/NAMESPACE` and restart-looped when `/run/netns` did not exist (every boot of a host where nothing else had created it), and then again on a host without `/var/lib/kubelet`: both were required `ReadWritePaths`, and systemd sets up the mount namespace before the `mkdir` that was meant to create one. The unit now creates both outside the sandbox and lists them as optional. Hosts that installed the unit earlier need the new file in `/etc/systemd/system` and `systemctl daemon-reload`. The same fault is fixed in `fluxvm-intelligence`, `fluxvm-memprof`, `fluxvm-topology`, `fluxvm-scx`, the Sentinel fleet, migration, upgrade and reconcile units and the FluxMesh units; `scripts/verify-systemd-units.sh` now fails a unit that lists a path which may be missing.

- **Stopping a VM no longer signals unrelated processes.** `stop`, `kill`, `delete`, `migration finish` and removing a migration receiver trusted the recorded pids of the VMM, `virtiofsd`, `swtpm`, `qemu-storage-daemon` and a netns VM's `dnsmasq`. After a reboot, or once such a process had died, the pid could belong to any other process, which was then sent SIGTERM and SIGKILL. A pid is now signalled only while its command line still names the VM (or the network namespace).
- **`migration/finish` no longer removes a `ceph-rbd` clone.** It stops the source and deletes its record, and that delete ran `rbd rm` on the source's clone, which is the disk the migrated guest runs on. Ceph refuses while the target has the image open, but not once it has closed it (the target stopped or lost its connection). FluxVM's own receivers do not take `ceph-rbd` VMs; this affects migrations to a destination set up outside them. The clone is now kept and the daemon logs its name: remove it with `rbd rm` once nothing uses it. `delete` still removes a VM's clone.
- **A netns VM's DHCP server ignores the host's `/etc/dnsmasq.conf`.** The per-namespace `dnsmasq` read it, so settings meant for the host's own server (`interface=`, `port=`, `dhcp-range=`, upstream servers, `conf-dir=`) could stop it from starting or change what a guest was offered. It is now started with `--conf-file=/dev/null`. If you relied on that file to configure netns guests' DNS or DHCP, those settings no longer apply.
- **Security: published ports listen on 127.0.0.1 unless you name an address (Linux).** `fluxctl run -p HOST:GUEST` said it forwards 127.0.0.1:HOST but sent no `host_addr`, so QEMU listened on every interface. The same held for `ports` and `expose` in a stack file (`fluxctl up`), for forwards added in Studio's new-machine form, and for the QEMU and Windows examples. All now listen on loopback; use `-p 0.0.0.0:HOST:GUEST`, `ports = ["0.0.0.0:HOST:GUEST"]` or Studio's "Let other machines reach these ports" to open one. **Behaviour change:** what relied on a published port being reachable from other machines must name the address, and the next `fluxctl up` on Linux recreates services that have `ports` or `expose`. VMs that exist keep listening where they did: recreate them. A `forwards` entry without `host_addr` in a create request to the API or a spec file still listens on 0.0.0.0, as documented (`fluxctl vm-spec check` says so).
- **A guest command killed by a signal reports 128+signal.** A plain exec reported `exit_code` -1, while a confined one (and a `procbox` sandbox) reported 128+signal; both now report 128+signal (137 for SIGKILL). The change is in the guest agent: guests with an older agent still report -1, which `fluxctl exec` turns into 255.
- **Memory snapshots of Kali VMs on a Mac can be restored.** Every restore failed with `invalid argument`. The USB keyboard and pointer behind a Linux guest's screen bring a USB (xHCI) controller, Kali's cloud kernel is built without USB, and Virtualization.framework saves a controller the guest never started but cannot load it again (a Debian 13 guest with its xHCI driver blocked fails the same way). A new VM from the built-in `kali` image now gets no USB keyboard and pointer (`apple.usb_input: false`; `fluxctl create --no-usb-input` for other guests without USB drivers). **Kali VMs created earlier keep the controller: create them again.** A restore that fails this way now says so.
- **Backup, backup restore and clone of a jailed Firecracker VM use the disk the VM runs on.** With `jailer.chroot_base_dir` on another filesystem than `state_dir`, the jail holds a copy of the disk and the guest writes to that copy; these three kept reading and writing the original in the VM's workspace, so a backup or a clone was the disk as it was before the first boot, and restoring a backup left the VM unable to start. **Backups and clones made of such VMs before this version do not contain anything the guest wrote.** Clone now also tells `qemu-img` the source disk's format instead of letting it guess from contents the guest controls.
- **Restarting a jailed Firecracker VM no longer wipes its disk.** `start` of a stopped VM with `[jailer] enabled` truncated the root disk to 0 bytes: the jail still held a hard link to it, and the fallback copy wrote the file onto itself. A kernel and cloud-init seed linked into the jail were truncated the same way. Jail files are now replaced by name and never written over, the root disk in an existing jail is kept (also when it is a copy on another filesystem, which the guest has been writing to), and the device nodes, pid file and sockets of the previous run are removed, so the restart works instead of failing with `mknod ... /dev/net/tun: File exists`. If a disk was replaced by a backup restore, a linked jail takes the new one and keeps the old as `rootfs.replaced`; a copied jail refuses to start and says which two files differ. **A disk already truncated cannot be recovered from the jail; restore it from a snapshot or backup.**
- **A jailed Firecracker VM no longer takes ownership of the shared kernel.** The kernel was hard-linked into the jail and the whole jail then chowned to the jailer uid, which changed the owner of the one kernel every VM boots from: a compromised VMM could rewrite it. The kernel is now placed after the jail is chowned, hard-linked only if it is root-owned, world-readable and not group- or world-writable, and otherwise copied into the jail. **Kernels that earlier versions chowned stay that way: give them back with `chown root:root` and check their contents against the original.** Until then each jail gets its own copy.

- **`fluxctl run` works on Linux without `-p`.** It waited up to 30 minutes for "the guest's address": a QEMU user-mode guest has none, and `run` added no SSH forward. It now adds one from a free port in 22000-22999 on 127.0.0.1, unless `-p` already forwards a loopback port to the guest's port 22.
- **A Firecracker VM is no longer reported as created when Firecracker has already exited.** `create` and `start` returned success as soon as the process was spawned, so a bad kernel, drive or tap (or a failing `jailer`) left a `running` VM with no process behind it. FluxVM now waits for Firecracker to answer on its API socket, which it does only once the microVM is running. If it exits, or stays silent for 30 seconds, the operation fails with the last lines of its log, the process and the network are removed, and so is a jail directory made for that launch.

- **A netns VM is no longer reported as created when its DHCP server is dead.** `create` (and `start`) returned success with a `guest_ip` although the namespace's `dnsmasq` had already exited, so the guest never got an address. FluxVM now waits for dnsmasq to report that it started; if it exits or stays silent for 10 seconds, the operation fails with dnsmasq's own message and the namespace, veth pair, NAT table and address block are removed. A host whose `/etc/resolv.conf` cannot be read (a dangling symlink made dnsmasq exit) now gets working DHCP, with guest DNS forwarded to 1.1.1.1 and 8.8.8.8 only. A `virtiofsd`, `swtpm` or `qemu-storage-daemon` that exits during startup is also noticed at once, and can no longer be taken for ready because it left its socket behind.
- **`kubectl kustomize deploy/k8s/gitops` works from a plain checkout.** It failed on files outside its directory, and with that restriction off the images still read `__VERSION__@sha256:__DIGEST__`. The directory now holds a rendering of `deploy/k8s` pinned by digest to image 0.4.22, regenerated with `scripts/render-k8s.sh` ([docs/container-image.md](docs/container-image.md#gitops)); the packaging checks fail when it is stale. The extra labels are no longer added to selectors. The release manifest is rendered as before.
- **A `flux-vm` VM started from a snapshot no longer runs on the snapshot's own disk.** `start-from-snapshot` (also behind warm sandbox slots) booted the VM on the copy kept inside the snapshot: everything the guest wrote went into the snapshot, a later plain `start` went back to the old disk without it, and deleting the snapshot deleted it. On the Firecracker engine, a memory restore could instead pair the saved memory with the VM's current disk. The VM's disk is now replaced by a copy of the snapshot's, and the snapshot is left unchanged; if the start fails the disk is put back as it was. **Behaviour change:** what the VM's disk held before is gone after a successful start from a snapshot, and the start takes a copy of the disk (instant where the filesystem can reflink). **A VM started from a snapshot before this version may have its only copy of recent writes in `snapshots/<tag>/snap.rootfs`:** copy that file over the stopped VM's disk before deleting the snapshot.
- **Warm pools from the CLI no longer leave a VM stuck in `creating`.** `fluxctl pool claim` exited while its background refill was creating the replacement; it now prints the claimed VM and then refills before it exits (run `fluxctl serve` for claims that return at once). `pool delete` also removes a member whose creation was interrupted. **A member without a guest agent is no longer paused as soon as its VMM starts:** FluxVM waits for a login prompt on the serial console (or for the console to go quiet, at most 3 minutes; 45 seconds when there is no output), so filling such a pool takes about as long as a boot.
- **A failed start from a snapshot on the `flux-vm` backend no longer leaves its hypervisor and network behind.** When `fluxvm-hypervisor` did not come up or refused the restore, the process (with any Firecracker it had started) kept running, and the tap or network namespace stayed. Both are now removed and the VM is recorded as `failed` with the reason; a hypervisor that exits is noticed at once instead of after 15 seconds. Starting a **paused** VM from a snapshot is now refused: stop it first (it used to start a second hypervisor over the paused one).

- **Stack service names work on Linux.** `fluxctl up` wrote `127.0.0.1 db` into each guest's `/etc/hosts` on a Linux host, so a service name pointed at the guest itself. Names now point at QEMU's gateway `10.0.2.2`, which relays to the exposed ports on the host. Run `fluxctl up` again to rewrite the block.
- **`fluxctl mac-fleet up` says why it cannot install.** The default `--via release` downloads a macOS package that no GitHub release has at present, and failed with curl's bare error; it now names the URL and asks for `--release-base`, and `--via brew` says the tap was withdrawn. The README's Mac quickstart also builds `fluxvm-usernet` (needed by `apple.usernet` guests), and `docs/macos.md` names the runner's current build path.
- **QEMU VMs get their egress filter and device allowlist again on newer toolchains.** Built with clang 21 and loaded on Linux 7.0, `fluxvm_qemu_egress.bpf.o` was rejected ("processed 1000001 insns"), and because both programs were loaded before either was attached, the VM ran with neither; the daemon only logged a warning. The IPv6 `::1` test is now free of branches, with the same verdicts. A failing egress filter now leaves the device allowlist attached, and the error is still logged. VMs already running need a restart.
- **The XDP service accelerator loads again.** `fluxvm_service_xdp.bpf.o` and its S/M/L tier objects used more than 512 bytes of stack in the IPv6 path ("invalid write to stack R10 off=-520"). Large temporaries moved to per-CPU maps, and IPv6 addresses are copied a word at a time.
- `scripts/test-verifier-budget.sh` also loads the QEMU egress and XDP service objects and checks the XDP stack; the new `scripts/test-qemu-egress-verdict.py` checks allow and deny in every egress mode.

- **A built-in image created without `cloud_init` is no longer an unreachable "localhost".** `fluxctl create --name web --image debian-13` and the Studio wizard's defaults booted with no hostname, user or key, and on a Mac reported no address. The daemon now gives such a VM a seed that sets the hostname to the VM name (so a `vz` guest reports its address); `fluxctl create` without `--spec` also adds your user name and first `~/.ssh` public key, with new `--user`, `--ssh-key` and `--hostname` flags. Studio's wizard offers the built-in images (new `builtin` list in `GET /v1/host/images`), shows a Mac path example on a Mac, and says when a machine would have no way to log in.
- **`POST /v1/sandboxes` refuses unknown fields.** A misspelled field such as `ttl_second` or `offlin` was ignored and answered 201: a sandbox with no lifetime and with the open NAT network. Unknown fields in the request and in its `volumes`, `procbox`, `oci` and `container` objects are now an error (HTTP 422 naming the field), also in `sandbox create --spec`. **Behaviour change:** a client that sent extra fields must drop them. Fields inside an embedded `spec` are not checked.
- **Studio no longer counts two different things as "needs attention".** Home reports host health (a missing backup makes "1 of 1 machine needs attention") while Overview's "Needs attention" counted failed VMs and showed 0; Overview now says **Failed machines**, with one list behind the number and the card, and links to Home. The backup hint also counts Mac backups (`fluxctl mac backup`), not only the daemon's `backups` folder. The **Migration** tab is shown only for QEMU and Cloud Hypervisor machines and polls only QEMU, so a Mac no longer logs an HTTP 400 every two seconds.
- **Installed LaunchAgents use your settings.** `kube cluster tunnel NAME --install-agent`, `kube agent install`, `kube agent node install`, `docker agent install`, `mac supervise --install` and `mac schedule install` now write the installing command's `--config`, `--state-dir`, `--server` and `--context` (or the current context, by name) into the plist, with paths made absolute; before, the agent used the default setup under launchd. A relative `--share`, `--kubeconfig`, `--socket`, `service install --state-dir` and `node-agent install --token-file` / `--state-dir` are made absolute too. A token is never written into a plist: installing with `--server-token` / `FLUXVM_TOKEN` is refused unless a context holds that token, and so is a config file with a relative `state_dir` or `run_dir`. Re-run the `install` of an agent you already have. See [docs/apple-k3s.md](docs/apple-k3s.md#what-an-installed-agent-is-told).

- **A multi-server k3s cluster works with `--config`, `--server` and `--context`.** The forwarder in front of the API servers is started as its own process and did not get those flags, so it looked for the servers in the default state directory and every `kubectl` connection was reset.
- **Behaviour change: `fluxctl exec` exits with the guest command's status.** It used to exit 0 whatever happened in the guest. It still prints the same JSON, and now exits with the command's code, as `ssh` and `docker exec` do: 124 when `--timeout-seconds` (or the default) ran out, 128+signal when a signal killed the command (see below), 1 when the guest agent did not run it (a policy it cannot enforce, for example). A script that runs `set -e`, or that expected 0 and read `exit_code` from the JSON, needs `|| true`. The same now holds for `qga exec`, `qga powershell`, `qga firewall-open|firewall-close` and `fleet exec|run` with JSON output (their table output already did), and `fleet exec` and `agent exec` no longer exit 0 on a timeout.
- **A Kali VM keeps its network after a stop and start.** Kali's cloud image ships `netplan-configure.service` disabled, and netplan 1.2 writes the network configuration from that unit in every boot, so the guest had a network on its first boot only. FluxVM's cloud-init now enables the unit early in the first boot, where it exists and is disabled; guests without it (Debian 13), with it enabled or with it masked are left alone. **Kali VMs created earlier keep the old seed:** create them again, or run `sudo systemctl enable netplan-configure.service` in the guest (from its console, if it has already lost the network) and restart it.
- **`fluxctl mac supervise --install` and `fluxctl mac schedule install` work without `--server`.** With no `--server`, no `--context` and no current context they installed a LaunchAgent that had no daemon: it exited with "need the daemon" and launchd started it again and again. They now write this Mac's daemon (`listen` in the config or `--listen`, normally `http://127.0.0.1:7788`) into the agent, and say so when nothing answers there yet. `mac supervise` and `mac schedule tick`/`run-now` run by hand use the same daemon, so an agent installed earlier starts working after the upgrade. The install is refused if that daemon requires a token (save it in a context), and `--state-dir` without `--listen`, `--config` or `--server` is refused, since it does not say which daemon serves that folder.

- **Forked Mac sandboxes get different machine IDs.** Over SSH the reset asked systemd for a new `/etc/machine-id`, and on a Mac guest systemd derives it from the VM's UUID, which every child restored from the same parent shares: the parent and both children kept one ID while the fork reported it as renewed. The ID is now random.

- **A Mac sandbox with no network can be forked with a unique identity.** Without the guest agent the reset runs over SSH, and its network step failed on a guest with no card (`networkctl reconfigure` with no interface), so `fork` refused every such guest.

- Docs: how to uninstall FluxVM for Mac and which files it leaves behind ([docs/install-macos.md](docs/install-macos.md)).

- **More than 50 commands in 30 seconds no longer fail on a Mac sandbox.** Commands go to a newer guest's sshd over vsock, where systemd's socket accepts 50 connections per 30 s; the rest failed with `Connection timed out during banner exchange`. FluxVM now lifts that limit early in the guest's boot. VMs created earlier keep the old seed: recreate them.

- **A restored Mac sandbox really does ask for its address again.** The single unplug of the guest's card after a memory restore often went unnoticed by the just-resumed guest, which then kept an address another running guest could be given. The card is now unplugged again until the NAT's lease database records a request, so such a restore can take several seconds longer.

- **A dropped connection no longer fails an image download.** Built-in images such as `debian-13` are tried three times.

- **A failed snapshot restore on a Mac leaves the VM as it was.** The snapshot's disk used to replace the VM's disk before the saved memory was loaded, and a failure (seen: Kali, "invalid argument"; also a locked screen) left the VM `failed` with that disk. Now the previous disk is put back, the VM stays `stopped` and startable, the snapshot is kept, and the error says so. A warm sandbox slot that will not restore is deleted and rebuilt. Why Kali's saved memory does not load is not yet known.
- The "requested disk size is smaller than the source image" error now gives the image's size and the smallest size to ask for.
- **Mac sandboxes: exec and files can no longer run in another guest that holds the same NAT address.** A restored guest (warm sandbox, snapshot restore, rewind, hibernate) kept its saved address while the NAT considered it free, so a later cold boot could get it too; the daemon's SSH did not check which machine answered. Now a restored guest asks for its address again, SSH goes through the VM's own runner (vsock) where the guest listens there (systemd 256+), and over the network only the host key the daemon chose for that VM is accepted. A stopped VM is no longer dialled, nor is a usernet VM's private `10.0.2.15` (that request returned HTTP 200 with exit code 255; it is now an error that says what to do). What stays unchecked is listed in [docs/macos.md](docs/macos.md#which-guest-the-daemon-talks-to). A clone now counts as a new cloud-init instance, so its first boot configuration runs again. Existing warm sandboxes are rebuilt. A MAC still used by a fork child is no longer reused when its parent is deleted.

- **A `vz` machine no longer dies when a client of its vsock proxy hangs up early.** Connecting to the proxy and closing before the guest had finished sending raised SIGPIPE in the runner and ended the process, and the machine with it. The runner now ignores SIGPIPE.
- **Ubuntu 24.04 guests on a Mac no longer lose SSH for good.** FluxVM's sshd settings named `PerSourcePenalties`, which OpenSSH before 9.8 rejects, and removed it only at the end of first boot. A connection before that made socket-activated sshd fail until `ssh.socket` hit its start limit. The option is now written, early in boot, only after the guest's sshd has accepted it. VMs created by an earlier version keep the old seed: recreate them.

- **No more repeating dataplane warning for user-mode VMs.** Reconcile no longer tries to repair an eBPF attachment for a VM with user-mode networking, which has no host interface, and logged `failed to repair FluxVM eBPF dataplane` every pass.

- **Deleting a VM with `storage=nbd` no longer signals an unrelated process.** `delete` (and a failing `create`) sent SIGTERM, then SIGKILL, to the `qemu-nbd` pid on the VM record without checking whose it was; once the export had died, or after a reboot, that pid could be anyone's. The export is now found by its own command line, which names the VM's socket.

- **Native KVM: guest exec over vsock no longer stalls, times out or resets.** The host end of the in-tree virtio-vsock device was only looked at when vCPU 0 happened to return from `KVM_RUN`, so with an idle guest a connection or a request waited for many seconds (the guest agent then logged `request not received in time`). The queue worker now waits on those sockets. A reply larger than the host socket buffer is also no longer cut off: the device holds back the guest's credit instead of resetting the connection, and one notify now drains the whole transmit ring.

- **Native KVM vsock: a host client that shuts down its write side gets the reply, and data sent with the `CONNECT` line arrives.** A half-close on the host socket closed the whole connection, so whatever the guest answered was lost; the guest is now told only that no more data is coming. Bytes written together with `CONNECT <port>` were discarded; they are now delivered first.

- **A `vz` machine created with `egress_allow` can reach the proxy by itself.** Only sandboxes got the in-guest forwarder and proxy settings; any such machine gets them now.

- **A delete interrupted after the VM record was removed now reclaims everything.** The next start only removed the workspace, jail tree and LVM snapshot; the `qemu-nbd` export, Ceph clone, shared-disk claim, Pod identity, network and egress policies, `vz` sign-in and MAC and a clone's base stayed behind. The delete intent now records what is needed and the replay runs the same cleanup as `delete`.
- **QEMU: a guest command may stay silent for longer than 10 seconds.** Any `exec` on the QEMU backend that printed its result more than 10 seconds after it started failed with `Resource temporarily unavailable (os error 11)` whatever `--timeout-seconds` said, while the command went on running in the guest. The host now waits as long as the request allows (the command's timeout plus a margin), and still gives up on a guest that never answers. Large replies are also read in blocks instead of one byte per system call.

- **Studio: search no longer blanks the page, and a Linux guest on a Mac has a Screen in fleet Studio.** In browsers where `scrollIntoView` returns a Promise (Chrome 159), opening the ⌘K search crashed Studio. Fleet Studio asked a `vz` Linux guest for a VNC console, which its node refuses; it now shows the guest's screenshots.

- **Scheduled k3s backups run again.** The daemon's hourly check called `fluxctl kube backup run-due --json`, which `fluxctl` refused, so no scheduled backup was ever taken that way. `run-due` now takes `--json`, and the daemon logs a warning when a scheduled backup fails.

- **`vz` machines: unplug, reconnect or move the network without a reboot** (`fluxctl vz network`, `/v1/vms/{id}/vz/network`, Studio's Network tab). `off` also cuts the egress proxy, keeps the guest agent, and holds across restarts, restores and forks.

- **Native KVM: a `--guest linux` run with several vCPUs ends at its boot marker.** Only the boot CPU's console writes were looked at, so a marker printed by a guest program running on another vCPU was missed (and left out of the returned serial log), and the 2-vCPU smoke scripts ran until their time limit. Every vCPU now records the console and wakes the boot CPU.
- **`build-image`: an agent added to a Rocky, RHEL or Fedora image now starts.** Files written into an image offline had no SELinux label, so an enforcing guest refused to execute them (`status=203/EXEC`), and the `restorecon` in the agent-token injector did nothing without saying so. The files are now labelled with the guest's own `setfiles`; the build fails if an enforcing guest cannot be labelled, and warns for a permissive one.

- **Mac features are reachable and work without setup.** `fluxctl create --secure-boot` and `--custom-virtio`; a "Mac features" group when creating a machine in Studio; cards for screen size, Secure Boot state, the virtio-flux device and macOS Recovery (`fluxctl vz recovery`). `rosetta: true` now sets up Rosetta and its cache inside a Linux guest by itself.

- **virtio-flux: shared memory.** The custom Virtio device has a configuration space and a 4 MiB shared memory region (optional feature bit 0), mapped in the guest from `/dev/fluxvm-shm`.

- **Container image: `kmod` is included.** Creating an agent-enabled QEMU VM in the image failed with `Failed to execute modprobe`. The Kubernetes DaemonSet still gives its `fluxctl` container no `/dev/nbd*`, which that create also needs ([docs/container-image.md](docs/container-image.md#what-a-daemonset-still-cannot-do)).

- **The root disk of a stopped machine with `asif_overlay` can be grown** (it was refused). The overlay is grown to the base's size when it is reopened.

- **Linux release: runs on GitHub-hosted runners and has a dry run.** The `v0.4.26-rc.1` run failed when a self-hosted runner lost communication during the workspace build. A pull request that touches the release path now builds, tests, packages and smoke-tests it, builds the image without pushing and signs a manifest with a throwaway key ([docs/linux-package.md](docs/linux-package.md#dry-run-nothing-is-published)).

- **Native KVM golden images no longer wait two minutes at boot.** An image built by `scripts/build-native-guest-image.sh` from Debian 13 ran `systemd-networkd-wait-online` into its 120 s timeout, holding up cloud-init and the guest agent: marking the only network card `RequiredForOnline=no` left wait-online nothing to wait for. The card is required again, so a DHCP lease ends the wait, and without DHCP it stops after 5 seconds. Rebuild existing images to get this.

- **The daemon no longer aborts with a stack overflow when creating an agent session.** Runtime worker threads now have 8 MiB stacks instead of the 2 MiB default (seen with `scripts/vz-rewind-live-test.sh` on a debug build).

- **`kube cluster`: a cluster whose first VM did not start can be deleted, and `doctor` no longer panics on it.** The daemon keeps such a VM as `failed`; the cluster now records and labels it, so `delete` removes it and rerunning `create` starts it. `doctor` overflowed when no server had joined.

- **`--help` works on `kubectl fluxvm`, `fluxvm-guard` and `fluxvm-bootstrap`** (they failed with `kind is required` or exited non-zero). `scripts/test-crash-recovery.sh --fork-spec` now configures the KVM engine its fork parent needs.

- **Studio and image import on a Mac.** Studio now recognises a Mac daemon (it lists the Linux backends too, so Studio took every Mac for Linux). The machine Network tab and the Host hibernation card no longer call Linux-only routes there, and the SSH keys card shows only for machines with the QEMU guest agent. `POST /v1/images/import` clones a raw disk with `cp -c` on macOS and skips the Linux-only boot repair with a warning instead of failing. `scripts/oci-udp-ports-live-test.sh` and `scripts/test-direct-datapath.sh` parse under bash 3.2, and three broken doc links are fixed. The Machines page has its own icon.

- **A delete interrupted by a daemon crash is now finished after restart.** A crash between recording the delete and removing the VM record left a stopped VM behind, because the pending delete was discarded as stale. It now runs again, unless the VM has since been protected. A hibernated VM cannot be imported under an id whose delete is unfinished.

- **Studio on phones and small windows.** Card header buttons and the image catalog actions wrap instead of being cut off, the Usage filters sit in one row instead of three full-width boxes, a single day no longer fills the whole Usage chart, and the Network byte counter reads in GiB / MiB.

- **`build-image` runs the guest's programs against a private `/dev`.** `packages`, `commands` and `enable_services` now run with a tmpfs holding `null`, `zero`, `full`, `random` and `urandom` mounted over the image's `/dev`, unmounted afterwards. The stand-in `/dev/null` file of the entry below did not work: on the current Ubuntu 24.04 cloud image `apt-get update` still failed with "cannot create /dev/null: Permission denied", and on Rocky 9 a changed `/dev/null` was left in the output image.

- **`docker ps --filter` and the other list filters on the built-in `docker.sock` are honoured or refused, never ignored** ([docs/docker-engine.md](docs/docker-engine.md#filters)). `docker ps` ignored `filters`, so `docker rm -f $(docker ps -aq --filter name=x)` named every container. `docker ps`, `images`, `network ls`, `volume ls` and `events` now apply the common filters and answer 400 or 501 for the rest. `docker run --label` values are kept (they were dropped). `docker rm -l`, and `docker rmi --platform`, are refused; `docker rmi` without `-f` answers 409 when it would drop other names of the image or one a container uses. Unit and route tests only, no real docker CLI.

- **The docker CLI's `run`, `ps`, `logs`, `stop`, `rm` and `exec` on the built-in `docker.sock`** ([docs/docker-engine.md](docs/docker-engine.md#how-a-container-behaves)). `attach` and `exec` now upgrade the connection (foreground `docker run` failed with "unable to upgrade to tcp, received 400"); `wait` sends its head before the exit (`docker run -d` hung); `1`/`0` query flags and `null` request fields are accepted (`logs`, `rm -f`, `attach`, `exec`); `docker create` no longer starts the process; `--rm` removes the container; `exec` reports the real exit code. **Native Linux containers:** `stop` and `kill` now end the processes (they only changed the record) and `start`/`restart` work, in `fluxctl` and the REST API too. Checked on Linux by replaying the CLI's requests against real native containers; **not run with a real docker CLI, and no container VM was booted on a Mac**.

- **In-tree KVM: userfaultfd demand-paged restore (`FLUXVM_KVM_UFFD=1`).** `crates/fluxvm-hypervisor/src/uffd.rs` binds `UFFDIO_API`/`REGISTER`/`COPY`/`ZEROPAGE`/`WAKE` and runs a `fluxvm-uffd` handler thread that answers each missing-page fault (including KVM's own) from `snap.mem`, prefetching `FLUXVM_KVM_UFFD_PREFETCH_PAGES` pages (default 16) and using the zero page for all-zero windows. Any failure (no userfaultfd, `EPERM` with `vm.unprivileged_userfaultfd=0`, missing `UFFDIO_COPY`, mlock/hugepage RAM) logs and falls back to the `MAP_PRIVATE` path. `userfaultfd` is now on the hypervisor seccomp allowlist. Unit-tested against real userfaultfd (user-mode faults); **the KVM-fault path is covered by an `#[ignore]`d test and was not run on a working KVM host**.
- **In-tree KVM: dirty-log incremental snapshots (`FLUXVM_KVM_DIRTY_LOG=1`).** After a full snapshot the RAM memslot gets `KVM_MEM_LOG_DIRTY_PAGES`; `snapshot_save` with a new optional `parent` (an earlier snapshot of the same VM) writes a `FLUXKVMD` delta of the pages in `KVM_GET_DIRTY_LOG` OR a software bitmap of host-side writes (virtio completions, balloon). Falls back to a full snapshot when a delta would be unsafe (vhost-net active, parent is not the latest snapshot, logging off). Vmstate is now `FLUXKVM1` v6 (adds a lineage block; v1-v5 still load); restore follows delta chains. Unit-tested (bitmap/range logic, delta format, chain restore); **the KVM ioctls are covered by `#[ignore]`d tests and were not run on a working KVM host**.
- **`docs/DOCKER-FREE.md`: the Docker-free gaps as they are in code.** Per gap (image builds, bind mounts, networks/Compose, smaller Docker-API-shim gaps): what works, what is refused and with which message, workarounds, and planned work. Notes that `fluxctl sandbox build`, `--mount` and the stack helpers are uncompiled scaffolds, and that `docker build` on the FluxVM socket builds macOS images only; `sandbox-build.md`, `sandbox-bind-mounts.md`, `sandbox-stacks.md` and `ROADMAP-DOCKER-FREE.md` status lines corrected.

- **VM environments: `fluxctl templates run debian|ubuntu|build|amd64|kvm`** ([docs/vm-templates.md](docs/vm-templates.md)). `templates` now also lists ready-made virtual machines. `run NAME` creates the VM, starts it if it is stopped, or only checks it if it runs, then waits for SSH, cloud-init and the template's checks; the exit status is 0 only when all pass. `--dry-run` prints the VM that would be made and a host preflight and creates nothing. A VM of the same name that the template did not make is never touched; changed options are reported and nothing is deleted or rewound without `--recreate`, `--reset` or `down NAME --delete`. `--snapshot` and `--reset` save and restore a `ready` snapshot; `-p`, `--share`, `--network` (macOS only), `--cpus`, `--memory-mib`, `--disk-gib` and your own `.toml` file adjust it. Works on `vz` (Apple silicon; `amd64` uses Rosetta, `kvm` nested virtualization) and QEMU on x86-64 Linux (`amd64` is refused there). **Built-in image names (`debian-13`, `ubuntu-24.04`) now resolve on x86-64 and ARM64 Linux too**, with x86-64 images on x86-64; before, the name was passed through as a file path on Linux. `fluxctl up` and the Compose and k3s templates are unchanged; Studio does not list the VM environments. Explain codes `TEMPLATE_VM_BLOCKED`, `TEMPLATE_VM_NOT_READY`. Unit-tested with a fake daemon and guest on Apple silicon and x86-64 Linux. Run for real on 2026-11-27: on an Apple M6 with macOS 27.3, local state directory, `amd64` (shared folder, private network, `--snapshot`, repeat run, stop, start, `--reset`, delete) and `kvm`; on x86-64 Linux with QEMU through a daemon on localhost, `debian` (port forward, `--snapshot`, repeat run, stop, start, `--reset`, delete), `ubuntu` and `kvm`. **Not run for real:** `build`; `debian` and `ubuntu` on a Mac; `--share` on Linux; creating a VM on Linux without a daemon; `--recreate` past its question; a template file of your own; ARM64 Linux.
- **Two things a Lima user expects: `fluxctl port-forward` and `fluxctl ssh --cwd`** ([docs/lima-parity.md](docs/lima-parity.md), which also lists what is still missing). `port-forward VM HOST[:GUEST]...` forwards 127.0.0.1:HOST on this machine to a running VM's loopback port over a detached `ssh -L`; `--list` and `--stop VM [HOST]` work without the daemon. TCP only, and nothing restarts a forward. Host keys are checked as `fluxctl ssh` checks them. `ssh VM --cwd` starts the guest shell or command in the guest folder that shows the current one, when it is inside a shared folder, and says so and stops otherwise (also when the share is not mounted, and on Firecracker, whose shares are copies). `ps -ww` now reads the command line of the `docker` and `kube` forwarders.
- **`build-image` on Ubuntu: `apt-get update` no longer fails with "cannot create /dev/null: Permission denied".** The `packages` and `commands` steps now get a stand-in `/dev/null`, a plain file every user can write (guestkit mounts guest disks `nodev`, so a device node cannot be opened), removed afterwards. This replaces the previous fix, which created device nodes and broke `build-image` on Rocky and Arch.
- **What needs attention now: `fluxctl alerts`, `GET /v1/alerts` and a Studio bell and Alerts page.** One short list built from data that already exists: warn and error events of the last 24 hours (`--since 7d`), backups and `mac schedule` runs that failed, running Mac instances whose healthcheck says unhealthy, and the problems of the cluster health model. Repeats fold into one alert with a count, errors come first, and each says what to do next, with a `fluxctl explain` code where one exists. `--json` prints the API document; exit code 1 when anything is an error, 2 when the list could not be read. `fluxctl alerts snooze|unsnooze KEY` (and `POST /v1/alerts/snooze|unsnooze`, admin) hides one for 24 hours (1 to 720), stored in `<state_dir>/alert-snoozes.json`. Read-only tokens can read the list; tenant tokens are refused, as it covers the whole host. Without a daemon, or when the local one wants a token, the CLI reads the state directory and says that Mac instance and machine health were not checked. Unit-tested, and tried on Linux with a throwaway state directory and a test daemon on localhost; **not run on a Mac or against a real unhealthy instance, and Studio was checked against the mock API only**.
- **`fluxctl agents show|stop|restart|repoint` and `logs -f`, `/v1/agents` and a Studio card** ([docs/agents.md](docs/agents.md)). `show NAME` prints one agent in full with the last lines of its log. `stop NAME` unloads it and keeps the plist. `restart NAME` reloads it. `repoint NAME [--program PATH] [--yes]` fixes a STALE agent whose program is gone (`repair` could not): it points the plist at the `fluxctl` or `fluxvm-agent` next to this one and loads it again, only with `--yes`; it never guesses for scripts. Hardening: the `<plist>.bak` backup is 0600 and not written through symlinks, the plist is replaced atomically, and a plist with an empty `ProgramArguments` is refused. `logs -f` follows a log. `agents list` and `GET /v1/agents` gain `runs` (how many times launchd started the job) so a crash loop shows, and `kube agent status` reports `running` and `runs` next to `loaded`. New routes under `/v1/agents` (list, repair, restart, log), and the mutating and log ones (repair, restart, log) now require an admin token. Studio Home has a "Background services" card with Restart and Log buttons. Unit-tested with a fake launchctl, and `scripts/agents-live-test.sh --install --yes` passed 41 checks on an Apple M6 (macOS 27.3, 2026-12-02), including a stale-then-repoint cycle on a throwaway node agent.
- **Fix: `fluxctl kube cluster token rotate` no longer panics.** Its `--server` flag shared the argument id `server` with the global `--server URL`, so clap aborted with "Mismatch between definition and access of `server`" on every invocation, `--agent` included. The flag is now `--server-secret` (`--server` cannot be reused: the global option owns the name). Found by `scripts/test-kube-apple.sh` on real hardware; a parse test covers it, and agent token rotation was proven on hardware (Apple M6, macOS 27.3).
- **Fix: `token rotate --server-secret` rewritten.** `k3s token rotate` has no environment variable for the new token, so the old code passed one that was ignored and left the cluster down with "bootstrap data already found and encrypted with different token". Now k3s generates the token, FluxVM reads it from `server/token`, aborts before touching any server if it did not change, and distributes exactly that value to the servers and agents. **Unit-tested only; not run on a real cluster.**
- **Fixes in `kube cluster`.** Plain `snapshot restore` on a multi-server cluster is refused, with a pointer to `--rejoin-servers`. `kube up --rosetta` refuses an existing VM that was created without Rosetta, and no longer advises purging when ssh fails. Every hint now says `kube cluster`. The docker context repair test no longer depends on the host's socket.
- **Fixes in the live scripts.** `scripts/test-kube-vz.sh`: the `kube git uninstall` call, a bash 3.2 guard for empty arrays, a digest-based pod for the Rosetta check, and a longer wait for the supervisor. `scripts/test-kube-apple.sh`: the self-test fake.
- **`fluxctl kube explain`** ([docs/kube-explain.md](docs/kube-explain.md)): explains a cluster problem in plain words. **Unit-tested only.**
- **Nodes that join later get `registries.yaml` copied before k3s starts**, so a private registry mirror applies from the first start. **Unit-tested only.**
- **`kube up` output:** numbered progress steps and a "What next" block at the end.
- **Studio:** error, loading and empty states on the cluster operations, checkpoints and workloads views (`KubeOps`, `KubeCheckpoints`, `KubeWorkloads`).
- **Docs:** new [docs/agents.md](docs/agents.md), [docs/kube-explain.md](docs/kube-explain.md) and `docs/kubeza-default.md` (a proposal, not implemented); broken links fixed; a helper-agent section.
- **New commands (unit-tested only; none run on a live cluster or with `--yes` on a Mac):** `kube drain NODE` and `kube uncordon NODE`; `kube resolver install|remove|status` (`/etc/resolver` for `cluster.local`); `kube lan forward --interface IFACE` (the API only, foreground, one private address); `kube kairon auto` (checks, then the pinned install). Everything that changes the Mac, exposes something or installs into a cluster prints a plan and needs `--yes`; no existing command runs any of it. `kube reach` now reports a half-installed resolver and names `kube resolver install`.
- **Fixed before wiring those up:** the drain plan counted cordoned and tainted nodes as able to take pods; a pod blocked by its budget was cleared when a same-named pod in another namespace was evicted; pods without a controller were not reported. The resolver accepted any IP as nameserver (now only the Service network) and ran `sudo mkdir` with nothing to write; its `--force` overwrite of foreign files, which could not be undone, is gone. The drafted LAN plan handed out a token the API server would never accept and started a `kube lan forward` that did not exist; it is replaced by a TLS pass-through relay of the API only. The drafted Kairon decision could try to install over an unhealthy release.
- **Still declared and compiling, called by no command:** `kube_provision.rs` (node descriptor, join bundle, a persistent-route daemon plist that is unsafe as written), `kube_kairon/mac_node.rs` (Mac node registration plan) and `kube_apple/distro.rs` (Kubeza distro seam). There is no `kube provision`, `kube route --persist`, `--distro` or Mac node command.
- **Docs: [docs/kube-connect.md](docs/kube-connect.md)**, a design note on connecting to a cluster from a Mac mini and other machines. Proposal, not implemented.
- **Backups of macOS instances and named volumes: `fluxctl mac backup create|ls|restore|rm|verify|schedule|run-due`** ([docs/macos-containers.md](docs/macos-containers.md#backups-instances-and-named-volumes)). A backup is a compressed archive plus a manifest (sha256, size, what was captured and what was not: secrets, registry logins and saved memory are never read) in `~/.fluxvm/mac-backups`; `--keep N` (default 7) removes the oldest ordinary ones. A free-disk preflight refuses in plain words with the amount needed (data plus 2 GiB) before anything is written. `restore` verifies the checksum first, never overwrites an existing instance or volume without `--replace`, and with it saves what it replaces as an automatic backup (newest 3 kept) first; a restored instance comes back stopped. `schedule NAME --every 24h` is run by the daemon every minute, or by `run-due` from cron; a running instance is skipped until the next interval. Studio: a Backups card on the Mac page over new admin routes `GET|POST /v1/mac/backups`, `POST /v1/mac/backups/{id}/verify`, `DELETE /v1/mac/backups/{id}`, `POST /v1/mac/backup-schedules` (restore is a copied command). Shared logic is `fluxvm_core::mac_backup`. Explain codes `MAC_BACKUP_NO_ROOM`, `MAC_BACKUP_CHECKSUM`, `MAC_BACKUP_NOT_FOUND`, `MAC_BACKUP_EXISTS`, `MAC_BACKUP_RUNNING`, `MAC_BACKUP_SCHEDULE`, `MAC_BACKUP_IO`, `MAC_BACKUP_SOURCE`. Unit-tested with temporary folders and a fake daemon; **not run against a real Mac, a macOS VM, a daemon or Studio in a browser**. The schedule takes a plain `--every` interval, not a cron expression.
- **Dependency upgrade (2026-11-24).** Major: `aya` 0.14 to 0.16 (`fluxvm-container-agent`: `HashMap::insert` now takes the key and value by reference; six call sites updated; compile-checked with `cargo check --all-targets`; **the eBPF map writes were not run on a kernel**). Not bumped: `containerd-shim` and `containerd-shim-protos` 0.11 to 0.12 (the shim is vendored and patched, see `vendor/containerd-shim/README.fluxvm.md`); npm and Go dependencies were not touched (the committed Studio bundles would need a rebuild).
- **VM housekeeping: `fluxctl protect|unprotect`, `df`, `prune`, `top`** ([docs/housekeeping.md](docs/housekeeping.md), research in [docs/RESEARCH.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/RESEARCH.md)). `protect NAME|-l SELECTOR|--list` sets the label `fluxvm.io/protected=true` (like `limactl protect`); `VmManager::delete` refuses a protected VM, so `fluxctl delete`, bulk delete, `DELETE /v1/vms/{id}` and `terminate` all answer HTTP 409 (new `fluxvm_core::protect`, `VmProtected` mapped in the API) until `unprotect`. `df [-v] [--json]` is a `docker system df`-style table (TOTAL, ACTIVE, SIZE, RECLAIMABLE) over `GET /v1/host/storage`; reclaimable means stopped, unprotected VMs. `prune [--older-than 7d] [-l SELECTOR] [--failed] [--yes]` previews by default, deletes only stopped (and with `--failed`, failed) unprotected VMs older than the limit, reports per-VM failures and exits non-zero on any. `top [--once] [--sort cpu|mem|disk|net|name] [--all] [--json] [--count N]` shows live per-VM CPU %, memory, disk and network rates from two `GET /v1/stats` samples. Explain codes `VM_PROTECTED`, `PROTECT_NO_TARGET`, `DAEMON_REQUIRED`, `PRUNE_BAD_AGE`, `TOP_BAD_SORT`. Tested at CLI level against an in-process fake daemon that uses the daemon's own protection guard and status codes, and at API level (real router and store: PATCH label, DELETE 409, unprotect, DELETE 204); **not run against a live daemon with real VMs, and `top` was not run on a terminal**.
- **Usage and cost report: `fluxctl usage [--by vm|day|label:KEY] [--since 7d] [--label SELECTOR] [--json]`, `GET /v1/usage`, Studio Usage page.** The daemon samples every VM once a minute (the same counters as `GET /v1/stats`: cgroups, the Mac runner, TAP devices) and adds the difference to a ledger of one bucket per VM per UTC day: CPU seconds used, memory GiB-hours given to a running VM, disk and network bytes, running seconds. The ledger is in `<state_dir>/usage.json`, saved every five minutes, capped at 90 days and 20,000 buckets, and needs no setup. Prices are optional `[usage]` keys (`cpu_hour`, `memory_gib_hour`, `disk_gib`, `network_gib`, `currency`) set with `fluxctl config set usage.cpu_hour 0.04`; with none set the report says "No rates set, showing units only" and how to set them. Label filters and grouping use the existing label selector. Explain codes `USAGE_BAD_QUERY`, `USAGE_UNAVAILABLE`. Unit-tested (aggregation, counter resets, bounds, rate math, rendering, vitest helpers); **not run against a real daemon, a Mac, or Studio in a browser**. A VM already running when the daemon starts is counted from its second sample, and paused VMs are not counted as running.
- **`docker build` on the FluxVM Docker socket is forwarded to the FluxVM builder** ([docs/docker-engine.md](docs/docker-engine.md#docker-build-on-the-built-in-socket)). `docker build` / `docker buildx build` against `{run_dir}/docker.sock` no longer answers 501: `POST /build` spools and unpacks the tar context (path-escape and oversize checks, gzip too), applies `.dockerignore` (Docker's rules; the build file is always kept), honours `-t` (several), `-f`, `--build-arg`, `--label`, `--target`, `--platform` and `--no-cache`, runs `fluxctl mac build` against the daemon, and streams Docker's JSON progress (`stream`, `aux.ID`, `errorDetail`). The image id comes from the Mac image store digest; built images appear in `docker images`. `/_ping` says `Builder-Version: 1`, but the docker 29 CLI still builds with BuildKit (buildx) unless `DOCKER_BUILDKIT=0` is set, so the socket refuses the `moby/buildkit` pull/create with a sentence naming `DOCKER_BUILDKIT=0 docker build -f Macfile ...`; BuildKit (`/grpc`, `/session`, `--secret`/`--ssh` via buildx) and flags that cannot apply (`--memory`, `--cpuset-cpus`, `--squash`, `--add-host`, `--network`, `--cache-from`, `--output`, git/URL contexts) are refused in plain English naming the `fluxctl mac build` equivalent. The engine now reports API version 1.44 (was 1.43): docker CLI v29 refuses 1.43 (`API version 1.43 is not supported by this client`), so `docker images`/`ps`/`run` did not work against the built-in socket from it before. `docker run` of a built macOS image is **not** wired: it answers with `fluxctl mac run NAME`. New: `fluxctl docker context repair` (re-points a `fluxvm` context whose socket is dead at the socket that answers), `fluxctl docker context install --builtin`, `fluxctl docker builds [--json]`, and Studio Images > Builds (build history card over `GET /v1/docker/builds`). The history keeps tags, flag names and results, never a build-arg value. Unit- and route-tested with a fake builder behind the `DockerBuilder` trait; **never run on a Mac, with a real macOS guest, or in a browser**.
- **Offline planning reports: `fluxctl host-compat check`, `fluxctl place advise`, `fluxctl bench-report check|compare`** ([docs/host-planning.md](docs/host-planning.md), research and sources in [docs/RESEARCH.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/RESEARCH.md)). `host-compat check SRC DST [--spec VM]` compares two JSON host descriptions (new [schema](schemas/host-description.schema.json)) and says whether a VM can live-migrate or restore a snapshot there: architecture, CPU vendor and flags (an error for a guest that sees the host CPU, a warning with a `cpu_template`), CPU model, hypervisor present and version (Cloud Hypervisor accepts the previous two releases and no backward migration, QEMU backward is a warning, Firecracker needs the same format and CPU model unless a template bridges them), destination memory and huge pages, bound NUMA nodes, passthrough devices, `vz` never. `place advise --host H --spec VM` turns a saved topology (`GET /v1/host/topology`) and a spec into a NUMA node, a `cpuset` of whole cores, a `hugepages` hint and findings for IOMMU groups, devices already assigned, devices on different nodes, memory not a multiple of a huge page size and, when nothing fits alone, nodes to span with their distance. `bench-report check|compare` defines `fluxvm-bench/1` (raw samples plus the method: clock start and stop, page cache, backend, guest image, density per vCPU; [schema](schemas/bench-report.schema.json)), prints nearest-rank p50/p95/p99 and compares two reports by threshold, refusing to compare different methods (exit 2) and ignoring p99 under 100 samples. Core logic is in `fluxvm_core::{host_compat, placement, bench_report}`; the CLI is `crates/fluxctl/src/host_plan.rs`; fixtures in `examples/planning/` are run by a test. Files are size-capped, counts and string lengths are capped, control characters are stripped before printing, and a JSON array is refused where an object is expected. Unit-tested with fixtures and hostile input; **read-only: nothing talks to a hypervisor, daemon or `/dev/kvm`, there is no daemon API or Studio page for these yet, and `compatible` means no known blocker, not a guarantee** (the rules come from vendor documentation, not from migrations run here; the Firecracker format-version table and libvirt CPU comparison were not read).
- **Dependency upgrades (2026-11-23).** `cargo update` (semver-compatible, 40 packages) plus these **major** bumps, each compile-checked with `cargo check --all-targets` and its crate's lib tests run: `qrcode` 0.14 to 0.15 (`fluxctl`; the `std` feature is now explicit because `QrError` only implements `std::error::Error` with it), `jsonwebtoken` 11 to 12 (`fluxvm-api`, `fluxvm-agent`; `EncodingKey::from_secret` now returns a `Result`, one test call site changed; the production code only uses decoding keys), `axum-server` 0.8 to 0.9 (`fluxctl`, `fluxvm-agent`, `fluxvm-api`; no source change), `kube` 4.2 to 5.1 and `k8s-openapi` 0.28 to 0.29 (`fluxvm-kube`, `fluxvm-microvm`; feature `v1_32` is gone in 0.29 so `v1_33` is selected, the lowest it offers; no source change, the code already used jiff timestamps; **not run against a cluster**, so the Kubernetes API level moves from 1.32 to 1.33 on the client side only). GitHub Actions: `sigstore/cosign-installer` v3 to v4 (`publish-image.yml`); `python-version` 3.12 to 3.14 in `agent-sandbox`, `all-features`, `devops-gates` and `mcp` workflows after `make test-policy`, `python/tests` and `examples/devops` passed on Python 3.14.4 (the Python workflows that use a matrix are unchanged). **Held back, with reasons:** `aya` 0.14 to 0.16 (the eBPF loader of `fluxvm-container-agent`: low-level API and eBPF, no way to load a program here); `containerd-shim-protos` 0.11 to 0.12 (tied to the patched `vendor/containerd-shim` copy, which must not be edited, so the pair has to move together upstream); `bytes` 1.12.2 and `uuid` 1.29.3 are pinned back to 1.12.1 and 1.29.2 in `Cargo.lock` because `fluxvm-hypervisor` uses them in the virtio-vsock and serial device models and in the snapshot code, and no equivalence proof was made (the hypervisor's own low-level crates `vm-memory`, `linux-loader`, `seccompiler` have no newer release); Node 22 stays (only Node 22 is on the build host, so the Studio and website tests could not be run on 24); the Dockerfile base `ubuntu:24.04@sha256:...` stays (the runtime image and its glibc floor check could not be built or run here; a base change needs `scripts/check-glibc-floor.sh` against a real build); Go and the Go client's `go 1.21` pin stay (no Go toolchain on the host). Other `uses:` pins not verified: `dtolnay/rust-toolchain@stable`, `Swatinem/rust-cache@v2`, `actions/setup-go@v7`, `actions/cache@v6`, `peter-evans/create-pull-request@v8`, `actions/upload-pages-artifact@v5`, `actions/deploy-pages@v5`, `actions/attest-build-provenance@v4`. The build host's CI differs from the workflows in one way: the host builds with `RUSTUP_TOOLCHAIN=stable` (Rust 1.100.0) and does not install a pinned toolchain. `docker_engine::extra::tests::rename_changes_the_name_and_refuses_clashes` failed once in the full `fluxvm-api` run and passed alone and on re-run (a flaky test, not investigated further).
- **`fluxctl mac compose` watch, scale, one-shots and a Mac fleet** ([docs/macos-containers.md](docs/macos-containers.md#compose-watch-scale-one-shots-and-a-fleet)). `compose watch` applies `develop: watch:` rules (`sync`, `sync+restart`, `restart`, `rebuild`; polling file times) and the `restart:` policies, and enforces `restart: on-failure:N` (N restarts, then the instance stays down and says so). `up --scale SERVICE=N`, a `healthcheck:` key (replaces the image's; what `service_healthy` waits for), and `depends_on: service_completed_successfully` (the command runs to the end, its VM is stopped when it succeeds, so it gives its slot back: the limit is now two VMs at the same moment, not two services). `up --fleet INVENTORY` (also `down`, `ps`, and `--dry-run` which explains where each service goes and why) places every service and copy on a Mac that holds its image and has a free slot, with a per-service `placement:` (`host`, `labels`, `ac_only`, `disk_gib`). In fleet mode `environment:` values go over ssh stdin into a 0600 file on the Mac that is sourced and removed, never into the command line; bind-mount `volumes:`, `secrets:` and `configs:` are refused in plain English. `profiles:` and `--profile` already existed. New explain codes `MAC_COMPOSE_CONDITION`, `MAC_COMPOSE_HEALTHCHECK`, `MAC_COMPOSE_SCALE`, `MAC_COMPOSE_PLACEMENT`, `MAC_COMPOSE_RESTART`, `MAC_COMPOSE_WATCH_RULE`, `MAC_COMPOSE_WATCH_NONE`, `MAC_COMPOSE_DEP_FAILED`, `MAC_COMPOSE_FLEET_VOLUMES`, `MAC_COMPOSE_FLEET_NO_ROOM`, `MAC_COMPOSE_FLEET_START`, `MAC_COMPOSE_FLEET_INVENTORY`. Studio: Copy-as-fluxctl entries (watch, scale, fleet plan) on each compose project of the Mac page. Unit-tested with fakes; **not run against a daemon, real Macs or a macOS guest**.
- **CLI conveniences: `completion`, `config get|set|ls|path`, `upgrade`, `templates`, `cheatsheet`.** `fluxctl completion bash|zsh|fish` prints a script and `completion install` writes the one autoloaded file for your shell (zsh also needs one `fpath` line, shown, and added only with `--edit-rc`); it is offered once on the first interactive run and says which file it will write. `config get|set|ls|unset|path` edit the same config file the daemon reads (new `[cli]` section: `upgrade_url`, `completion_offered`); `set` checks the result like `config check` and writes nothing if the key is unknown or the value cannot work. `fluxctl upgrade [--check]` finds the latest release (`cli.upgrade_url`, `--url`, or `$FLUXVM_RELEASE_BASE`, default the public GitHub releases), shows what changes and replaces the binary only after its SHA-256 matches, refusing without a checksum; it asks first and keeps `fluxctl.previous`. `templates ls|show|run|down` start built-in Compose and k3s stacks (Postgres and Adminer, Redis, Mailpit, nginx, whoami). Studio gains Templates and Cheatsheet pages (`GET /v1/stack-templates`, `POST /v1/stack-templates/{name}/run`, `GET /v1/cheatsheet`). Explain codes: `CONFIG_*`, `UPGRADE_*`, `TEMPLATE_*`, `COMPLETION_SHELL_UNKNOWN`.
- **Studio: a Mac page for `fluxctl mac`** ([docs/macos-containers.md](docs/macos-containers.md#studio-the-mac-page)). New **Mac** page lists the instances (state, image, CPU, memory, ports, age), with Start, Stop, Restart, Kill and Remove (Kill and Remove ask twice), a log viewer, an inspect panel, the local image list, compose projects (read-only), registry login status (names only, never a password) and this Mac's host health; every part has a Copy-as-fluxctl button and errors say what to do next (the two-macOS-VM limit, a locked login session, a world-readable login file). Home gets a "Mac instances" card. New admin routes `GET /v1/mac` and `POST /v1/mac/instances/{id}/{start|stop|restart|kill|rm}` (in OpenAPI); the actions keep the labels the CLI keeps. Unit-tested (Rust views and label patches, vitest helpers); **not run against a real daemon, a Mac, or Studio in a browser**.
- **`fluxctl mac` image/instance parity, remaining pieces:** `mac export NAME --output FILE` (stopped instance to a `save`-format tar), a `FILE.sha256` checksum written by `mac save`/`export` and checked by `mac load` and `mac import` (which now also accepts a tar), `mac manifest inspect REF [--json]` (registry manifest, platforms, layers), and `mac stats --no-stream` / `--format`. New explain codes `MAC_ARCHIVE_CHECKSUM`, `MAC_EXPORT_RUNNING`, `MAC_MANIFEST_UNREADABLE`. `tag`, `history`, `save`/`load`, `wait`, `port`, `commit`, `image prune` and `search` already existed. Studio: Copy-as-fluxctl entries on the Images OCI tab. Unit-tested with fakes; **not** run against a real macOS VM or registry. See [docs/macos-containers.md](docs/macos-containers.md).
- **Image supply chain: `fluxctl image sbom|sign|verify|scan|policy`** ([docs/image-supply-chain.md](docs/image-supply-chain.md)). `sbom` writes SPDX 2.3 or CycloneDX 1.5 JSON from the layers' dpkg, apk, Python and Node package databases (whiteouts honoured, cached by digest, no network once the image is cached; RPM, Go, Rust and Java are reported as not read, never as empty). `verify` checks the signature against your trust store (the same keys and referrers as `mac keys` / `mac verify`) and re-hashes the local layers, prints one plain verdict (TRUSTED, UNSIGNED, signed by an untrusted key, INVALID) and exits 1 unless trusted; `sign` attaches a signature. `scan` matches the SBOM against `<state_dir>/oci/advisories.json`, offline by default; `--update --source FILE_OR_URL` loads OSV records or FluxVM advisory JSON (no feed is chosen for you), every report says "advisory data is N days old" or that nothing was checked, and `--fail-on` exits 2 rather than pass an image with no data. `policy init|show|check|overrides` manages `<state_dir>/oci/policy.toml` (`block_unsigned`, `block_severity`, `allow`, `deny`), which the daemon applies when a container sandbox starts on both the `vz` and native Linux runtimes (HTTP 403, codes `IMAGE_POLICY_DENIED|UNSIGNED|VULNERABLE`); `sandbox run --policy-override` / `oci.policy_override` bypasses it with a `POLICY OVERRIDE` warning on the audit log target, a line in `policy-overrides.log` and a Studio banner. New `fluxctl explain` codes `IMAGE_*` (13). Studio: Images, Security tab (badge per image, Download SBOM, Copy as fluxctl) backed by new read-only `GET /v1/oci/security` and `GET /v1/oci/images/{what}/sbom`. Unit-tested with synthetic layers; **not run against a real registry, a real image, a cosign-signed image, a Mac or Studio in a browser**; no vulnerability feed was fetched, so scan results were only tested against hand-made advisories.
- **Named checkpoints for macOS instances** ([docs/macos-containers.md](docs/macos-containers.md#checkpoints-save-a-state-come-back-to-it)). `fluxctl mac checkpoint NAME [TAG] [--disk-only]` saves a checkpoint (memory and disk of a running instance, disk of a stopped one; no tag gives `ckpt-<time>`), `mac checkpoints [NAME] [--json]` lists them with kind, size and age, `mac checkpoint restore|rm NAME TAG`, `mac run --from-checkpoint NAME:TAG [-- CMD]` brings an instance back (instantly when the checkpoint holds memory) and `mac diff NAME TAG [OTHER]` says how much of the disk differs (1 MiB blocks; memory not compared). Built on the daemon's existing snapshot calls, not a new mechanism. **Every restore now saves the current state first** as `auto-before-restore-<time>` (newest 3 kept, named ones never pruned) and says how to roll back; the safety net is in the daemon (`POST /v1/vms/{id}/restore` takes `safety_checkpoint`, default true, and answers with the tag), so Studio and the CLI share it, and a restore is refused with nothing changed if it cannot be saved. The daemon now checks free disk before saving a macOS checkpoint (4 GiB, plus the guest's memory size for a memory checkpoint) and refuses in plain words. Studio: the Protect tab is now Checkpoints (memory or disk-only badge, automatic ones marked, "disk only" option, "Start from this", rollback toast); it also fixes saving a snapshot of a stopped macOS machine, which asked for memory and failed. New explain codes `MAC_CHECKPOINT_EXISTS`, `MAC_CHECKPOINT_MISSING`, `MAC_CHECKPOINT_AMBIGUOUS`, `MAC_CHECKPOINT_TAG`, `MAC_CHECKPOINT_SAFETY`, `MAC_CHECKPOINT_NOT_SAVABLE`, `MAC_CHECKPOINT_OS_UPDATED`, `MAC_CHECKPOINT_NOT_LOCAL`, `MAC_FROM_CHECKPOINT`. `mac update` only edits labels and the restart policy, so it takes no checkpoint. Unit-tested with fakes; the Studio bundle type-checks, passes its tests and builds; **not run against a real daemon, a macOS guest or Studio in a browser**.
- **`fluxctl mac build` Docker build parity** ([docs/macos-containers.md](docs/macos-containers.md#docker-style-build-flags-secrets-ssh-labels-platform-build-arg-checks)). New `--secret id=NAME,src=FILE|env=VAR` with `RUN --mount=type=secret,id=NAME[,target=/path]` (copied into the guest for that one step, mode 600, removed before the step ends and before the cache snapshot; never in the plan, cache key, image or our messages, with a redaction guard on error text), `--ssh default` with `RUN --mount=type=ssh` (agent forwarding, no key copied), `--label KEY=VALUE`, `--platform darwin/arm64` (anything else refused), `--build-arg` warnings (unused or misspelled name, ARG with no value, credential-looking name), and `.dockerignore` read when there is no `.macignore`. `--target` is **not** supported (a Macfile has one stage): the flag answers in plain English with the two-Macfile alternative. All flags work with `--dry-run`; the MCP `mac_build_dry_run` tool takes `platform` and prints the warnings. New `fluxctl explain` codes `MAC_SECRET_MISSING`, `MAC_SECRET_CLEANUP`, `MAC_SSH_AGENT_MISSING`, `MAC_PLATFORM_UNSUPPORTED`, `MAC_BUILD_TARGET_UNSUPPORTED`, `MAC_BUILD_ARG_UNUSED`, `MAC_BUILD_FLAG_INVALID`. Unit-tested with fakes on a Linux host; **never run against a real macOS guest**. Output printed by a guest command is not redacted. No Studio page builds Mac images, so there is no Studio change.
- **Docker-style apps on a k3s cluster: `fluxctl kube run IMAGE`** ([docs/kube-apps.md](docs/kube-apps.md)). `kube run` creates a labelled Deployment and Service, waits until ready, and prints a URL by forwarding a free local port (`--detach`, or no terminal, skips the forward); `kube apps` now also lists your apps with their state; new `kube shell`, `kube scale`, `kube rollout undo|restart`, `kube rm` (also removes a gateway route made by `kube expose`) and `kube expose` (hands to `gateway expose`); `kube forward APP PORT` takes the port as a second argument. The cluster is picked automatically when `~/.kube/fluxvm-*.yaml` has exactly one; only objects labelled `app.kubernetes.io/managed-by=fluxctl-app` are ever changed or deleted. New `fluxctl explain` codes `APP_IMAGE_PULL`, `APP_CRASHING`, `APP_OUT_OF_MEMORY`, `APP_NOT_READY`, `APP_NO_CLUSTER`, `APP_CLUSTER_AMBIGUOUS`, `APP_PORT_TAKEN`, `APP_NAME_TAKEN`, `APP_NOT_FOUND`. Studio gets an Apps page (run form, list with plain-English state, logs, shell, scale, remove, Copy as fluxctl) over new `GET|POST /v1/kube/{cluster}/apps` and `POST .../apps/{ns}/{app}/delete`. Shared logic is `fluxvm_core::kube_app`. Unit-tested with a fake kubectl and fixtures; **not run against a live cluster, and the Studio page was not opened in a browser**.
- **Mac fleet operations** ([docs/mac-fleet-ops.md](docs/mac-fleet-ops.md)). `mac-fleet templates distribute` now forwards the login saved by `mac login` (only the template's registry, over the ssh stdin pipe, a 0600 file on the Mac removed when the script ends) when the environment pair is not set; `fluxvm_image::oci_registry::Credentials` no longer derives `Debug` and prints `<redacted>` for the password. New `mac-fleet cordon` / `uncordon`, `drain --wait` (waits until no macOS guest is left), `top` (macOS VMs against the 2-per-Mac limit, thermal, disk, power; live in a terminal), and `add` (ssh check, preflight, install, runner validation, an exact fix per problem; no longer an alias of `up`). Studio has a **Mac fleet** page (`GET /v1/mac-fleet`) with Copy as fluxctl. Explain codes `FLEET_ADD_BLOCKED`, `FLEET_DRAIN_TIMEOUT`, `FLEET_HOST_THROTTLED`, `FLEET_DISK_LOW`. Unit-tested with fakes; **not run against real Macs**.
- **`fluxctl mac` Docker resource parity** ([docs/macos-containers.md](docs/macos-containers.md#volumes-ports-and-networks-docker-resource-parity)). New `mac volume create|ls|inspect|rm|prune` and `-v NAME:/path` on `mac run|create` (host folders under `~/.fluxvm/mac-volumes`, shared over virtiofs; refused for removal while any instance holds them). `-p` is checked before the VM exists: ports below 1024, duplicates, a running instance's port, or another program listening, each with a plain message and a free port to try. New `mac network ls|inspect` that says plainly what the macOS NAT does not do, with `create|rm|connect|disconnect|prune` refused with the alternative. `mac system df` gains a Volumes row and free disk space; `mac system prune` gains `--volumes`, `--dry-run`, `--json`, a table of what goes with sizes, and "free now / after" (warning when the Mac is nearly full). `mac cp` already worked both ways. New admin `GET /v1/mac/disk` for Studio (no page yet). New explain codes `MAC_VOLUME_NAME`, `MAC_VOLUME_NOT_FOUND`, `MAC_VOLUME_IN_USE`, `MAC_VOLUME_IO`, `MAC_PORT_IN_USE`, `MAC_PORT_PRIVILEGED`, `MAC_NETWORK_UNSUPPORTED`. Unit-tested with fakes on a Linux host; **not run against a daemon, a real Mac or a macOS guest**; compose still refuses named volumes.
- **Backup and restore for k3s clusters** ([docs/kube-backups.md](docs/kube-backups.md)): `fluxctl kube backup [--to DIR|s3://BUCKET/PREFIX]`, `kube backups` (age, size, kind), `kube backup verify|prune|schedule|run-due`, and `kube restore BACKUP|--latest --yes` (a checkpoint label still works). Builds on the cluster lifecycle's datastore backup and restore. Every backup is verified on write (checksum, complete archive, token, datastore) and a bad one is deleted; scheduled backups are on by default for new clusters (daily, newest 7 kept, run hourly by the daemon or any cron); free space must cover the last backup plus 2 GiB or old scheduled backups are removed to make room and otherwise nothing is taken; manual backups are never removed automatically; upgrades and restores take a backup first (upgrade now goes through the same checks). Studio Home gains a Backups card (back up now, verify, restore with a two-step confirm, automatic-backup switch, Copy as fluxctl) on new admin routes under `/v1/k3s/`. New `fluxctl explain` codes `BACKUP_DISK_LOW`, `BACKUP_CHECKSUM_MISMATCH`, `BACKUP_NOT_RESTORABLE`, `BACKUP_NOT_FOUND`, `RESTORE_NEEDS_CONFIRM`. Unit-tested; **not run against a real cluster, a real S3 service or Studio in a browser**.
- **`fluxctl doctor` checks the whole setup** ([docs/doctor.md](docs/doctor.md)): one green/yellow/red line each for virtualization, disk space, heat and the login session, the daemon, the docker context, registry logins, Kubernetes, a Mac fleet (`-f inventory`), the gateway add-on and the support bundle, each non-green line with the exact next command in plain English. It reuses the cluster health model (`fluxctl cluster status` and `fix`) and the host health probes instead of adding checks; the new pure report is `fluxvm_core::setup_doctor`. `--fix` applies the safe fixes of `fluxctl fix` plus the docker context and stale MCP paths (never sudo, never security settings); `--json` for scripts; when something is red it offers a support bundle (`--bundle` writes it without asking). New `GET /v1/doctor` and a Studio Home **Check my setup** card with a button (the daemon marks what only the CLI can see as not checked, with the command). The old per-check report is `fluxctl doctor --classic` (also `--host-only`); `scripts/stack-check.sh`, `test-kube-apple.sh` and `test-kube-vz.sh` now use it. Unit-tested; **not run against a real Mac, a real fleet or Studio in a browser**.
- **`fluxctl mac login|logout|logins` and `mac fork`:** `mac login REGISTRY [-u USER] [--password-stdin]` saves a registry login (mode 0600 file in `~/.config/fluxvm`, refused if group or world accessible; password from stdin or a no-echo prompt, never an argument, never printed) after one `/v2/` check, saying plainly what was not verified when the registry is unreachable; `mac pull`, `push`, `verify`, `sign` and `search` use the login of their own registry automatically (environment variables still win). `mac logout REGISTRY|--all`, `mac logins [--json]`. `mac fork NAME -n N [--name-prefix P] [--start]` makes N stopped instances from a stopped instance's disk by APFS clone, each a cold boot with its own name and `fluxvm.mac.forked-from`; `--start` refuses to exceed 2 running macOS VMs. New `fluxctl explain` codes `MAC_REGISTRY_LOGIN_FAILED`, `MAC_REGISTRY_CREDS_PERMISSIONS`, `MAC_FORK_SOURCE_RUNNING`, `MAC_FORK_SLOTS`. Unit-tested with a loopback fake registry and daemon; not run against a real registry, daemon or Mac. No Studio page exists for Mac instances or registry credentials, so there is no UI.
- **Built-in Docker engine: the day-to-day commands.** `docker restart`, `kill` (`KILL`/`9` and `TERM`/`15` only; other signals answer a Docker-style 501), `pause`/`unpause` (501 with the reason if the VM backend cannot), `top` (runs `ps` in the guest), `stats` (one sample with `stream=false`, otherwise one per second; CPU is a lifetime average), `rename`, `events` (container lifecycle from the daemon's event log), and honest `network ls/inspect` (one `fluxvm-nat` network) and `volume ls/inspect` (always empty). `POST /build` and every other unsupported route answer a Docker `{"message": ...}` body naming `fluxctl mac build` or `fluxctl docker up`. Also fixes the `/v1.43/...` version prefix, which was stripped after routing and so never matched. Studio's Docker page gains Pause/Unpause/Kill buttons, a Stats readout and an "unsupported by the built-in engine" note with the one command (new admin `GET /v1/docker/containers/{id}/stats`; `kill|pause|unpause` accepted by the existing action route). Table in [docs/docker-engine.md](docs/docker-engine.md#what-the-built-in-dockersock-supports). Unit-tested with in-process handlers and fakes; **not run against a real daemon, a Mac, or Studio in a browser**.
- **`fluxctl mac compose` Docker Compose parity** ([docs/macos-containers.md](docs/macos-containers.md#docker-compose-parity)): `up --wait` (docker's spelling of `--wait-healthy`; `--wait SECS` still sets the SSH wait; `--wait-timeout` is an alias of `--health-timeout`), `config` (resolved file, `--quiet`, `--format json`, `--services`), `stop`, `start`, `images`, `pull`, `push`, `ls`, `run SERVICE [CMD]` (`--rm -e -w -u`; a new VM, refused up front when both macOS slots are in use), `top`, `cp`; and file features `extends`, `include`, `secrets`/`configs` (file-based only, shared read-only; `external`, `environment`, inline `content`, `uid`/`gid`/`mode` are refused with a plain message), `env_file` lists and `required: false`, `${VAR}` interpolation with a `.env` file (bare `$VAR` is left alone), `x-` keys, YAML `<<` merge and an ignored `version:`. A key this tool does not implement is still an error, now naming the key and what to do. New `fluxctl explain` codes `MAC_COMPOSE_KEY_UNSUPPORTED`, `MAC_COMPOSE_VARIABLE`, `MAC_COMPOSE_INCLUDE`, `MAC_COMPOSE_FILE_MISSING`, `MAC_COMPOSE_NOT_UP`. Built and unit-tested with fakes on a Linux host; **not run against a daemon, a real Mac or a macOS guest**. No Studio page exists for macOS instances, so there is no Studio change.
- **`fluxctl mac` Docker container-lifecycle parity** ([docs/macos-containers.md](docs/macos-containers.md#create-kill-update-and-the-run-flags-docker-parity)). New `mac create` (the VM without starting it; `mac start` boots it; no restart policy starts it first), `mac kill [-s KILL]` (ends the runner at once; any other signal is refused with the alternatives) and `mac update NAME [--restart] [--label]` (`--cpus`/`--memory` are refused: the daemon cannot resize an existing macOS VM, and the message says how to recreate it). New `mac run|create` flags: `--entrypoint`, `--pull always|missing|never` (default `missing`: a registry reference that is not in the local store is now **pulled automatically** instead of failing), `--health-cmd` with `--health-interval|--health-probe-timeout|--health-retries|--health-start-period` and `--no-healthcheck` (stored on the VM in the label `fluxvm.mac.healthcheck`; `mac health`, `--wait-healthy` and `mac supervise` use it before the image's HEALTHCHECK). The per-probe timeout is `--health-probe-timeout` because `--health-timeout` already means how long `--wait-healthy` waits. `--network` and `--platform` are refused with a reason. A Macfile `HEALTHCHECK` accepts `--start-period=`. New daemon route `POST /v1/vms/{id}/kill` (admin; also in the OpenAPI list). `mac create --json` and `mac update --json` are golden-tested. New explain codes `MAC_FLAG_NOT_APPLICABLE`, `MAC_PULL_POLICY`, `MAC_HEALTHCHECK_FLAGS`, `MAC_CREATE_RUN_ONLY`, `MAC_UPDATE_NOT_SUPPORTED`, `MAC_KILL_SIGNAL`, `MAC_KILL_UNAVAILABLE`. Unit-tested with fakes; **not run against a real daemon or a macOS VM**; Studio has no macOS-instance page, so CLI only.
Observability and inspection parity for `fluxctl mac` ([docs/macos-containers.md](docs/macos-containers.md#inspecting-and-observing---format---since---filter-system-info)). Unit-tested with fakes and fixed clocks; **not run against a daemon or a real Mac**. Everything works with no flags or set-up; Studio has no `fluxctl mac` page, so nothing was added there.

- `mac inspect --format` (`-f`): a documented Go-template subset (`{{.State.Status}}`, `json`, `index`, `range ... end`, `\n`, `\t`; field names ignore case and underscores). Anything else is refused with the supported list. Same engine for the new `mac images --format` (also `table`). `mac ps --filter` gains `project`, `service`, `ip` and `publish`.
- `mac events --since DURATION|TIMESTAMP|DATE` and `--filter KEY=VALUE` (`type`, `event`, `name`, `image`, `project`, `status`, `cluster`, `label`), also with `-f` and `--json`.
- `mac logs -t` (with `-f`) stamps each new line with the time fluxctl received it; lines already in the log show `-`. `mac logs --since` is **refused** with a plain message, because the VM console log has no per-line times and none is invented.
- New `mac system info` and `mac system version` (`--json`, schema 1, golden-tested): versions, Mac and macOS build, instances n of 2, images and disk, store path and the doctor summary; they work without a daemon.
- New explain codes `MAC_TEMPLATE_SYNTAX`, `MAC_FILTER_INVALID`, `MAC_TIME_INVALID`, `MAC_LOGS_NO_TIMESTAMPS`.
- Not built: `mac export` (it would duplicate `mac commit` plus `mac save`; a disk alone does not boot).

- **Host-safety overrides:** `FLUXVM_SKIP_SESSION_CHECK=1` skips the locked-session check before a restore, and `FLUXVM_IGNORE_THERMAL=1` admits a new `vz` VM on a throttled Mac (logged, with an `admission.override` audit event). Both accept `1`, `true`, `yes` or `on`; anything else leaves the guard on. The refusal messages now name the override.

- Saving a macOS VM now asks the runner (`save-support`) first and refuses with the framework reason before any snapshot directory is made; an old runner never blocks a save. The `fluxctl mac` template store records the macOS build each template was added on (`Store::host_build`), not yet read by any command. Unit-tested; not run on a real Mac.
- **`kube apple platform` extras:** `prometheus-stack NAME [--retention]` (a k3s `HelmChart`, chart 93.6.1, contents fetched by the cluster, not hash-checked), `storage-local-path NAME [--class --retain --default --apply]`, `storage-longhorn` (guidance text only, installs nothing) and `kairon-label NAME --label KEY=VALUE [--node N]` (adds the `kairon.zyvor.dev/` prefix). Not applied to a real cluster; generators are unit-tested with a fake remote.

Mac compose gaps filled ([docs/macos-containers.md](docs/macos-containers.md#compose)). Unit-tested with fixtures; **not run against a daemon or a real macOS VM**.

- `mac compose up --no-build` (a `build:` service with no image in the store is an error), `up --wait-healthy` (after the last service started, wait until every service whose image has a HEALTHCHECK is healthy) and `up --health-timeout SECS` (also bounds the `service_healthy` waits, which were fixed at 600 s).
- `depends_on` conditions are validated when the file is read: `service_completed_successfully` and unknown conditions are refused with a reason instead of being treated as "started", and a dependency on a service in a profile that is not enabled names the `--profile` to pass.
- Instances created by `compose up` now carry `fluxvm.mac.owner` and `fluxvm.mac.created`, like `mac run`.
- **Mac fleet: `mac-fleet logs`, `mac-fleet events`, `mac-fleet inventory import`, `mac runner --sweep-all`** ([docs/mac-fleet-ops.md](docs/mac-fleet-ops.md)), ported from the `feat/mac-fleet-ops` branch; the branch's own rolling upgrade, runner pool, lease, shutdown guard, `status --detail` and `--fleet` listings were not ported because main has its own. `logs --name N` finds a guest on whichever Mac has it, `events` merges every Mac's `mac.*`/`kube.apple.*` events by time, `inventory import` builds or extends an inventory from `--hosts-file`, `--ssh-config` or `--bonjour` (`--merge` keeps existing entries), `--sweep-all` removes every fleet guest and idle runner at start, and `FLUXVM_MAC_FLEET_LEASES=off` is a second spelling of `FLUXVM_MAC_FLEET_NO_SHARED_LEASES=1`. Unit-tested with fakes; not run on real Macs.
- **The gateway is reachable from the normal cluster flow.** `fluxctl kube cluster create NAME` (alias `kube apple create`) on a terminal now asks "Install the Envoy gateway so you can reach apps by name? [Y/n]" when no `--addons`, `--gateway` or `--no-gateway` was given; new `--gateway` (same as `--addons envoy-gateway`) and `--no-gateway` flags skip the question. With no terminal and no flag the behaviour is unchanged (no gateway), and an explicit `--addons` is never overridden. The choice is recorded in `platform.choices` of the create report. The decision is a pure function with unit tests. `ENVOY_GATEWAY_NOT_INSTALLED` now names the single command `fluxctl kube cluster platform envoy-gateway NAME`, and `gateway expose` installs through that same command. Studio: the Gateways tab shows an "Envoy Gateway is not installed" empty state with that command and "Copy as fluxctl". Unit-tested only; **not run against a live cluster, Studio not viewed in a browser** ([docs/gateway.md](docs/gateway.md#install-envoy-gateway-on-a-fluxvm-k3s-cluster)).
- **`fluxctl support-bundle`** ([docs/support-bundle.md](docs/support-bundle.md)): one `.tar.gz` (default `~/fluxvm-support-<timestamp>.tar.gz`, mode 600, never overwrites) with versions, the cluster health report (the `cluster status --json` document), the last N lines of the daemon and VM console logs (N is bounded, 10 to 10000), instance and cluster lists (VM request bodies are left out), the effective config, and disk, memory and network facts. No flags or set-up needed, and it works with the daemon down: each part it could not get is listed in `MANIFEST.txt` and on screen with the reason and next step. Secrets are removed by a pure, unit-tested `fluxvm_core::support_bundle::redact` (private keys, auth headers, cookies, bearer tokens, URL passwords, secret query parameters, secret-named keys, `--token`-style flags, GitHub/AWS/Slack/API-key/JWT/k3s-join-token formats); kubeconfigs and key files are never read; a final scan of the finished archive fails closed (`SUPPORT_BUNDLE_SECRET_LEFT`, nothing written). Prints "Review before sharing; secrets are removed but check for anything private." New health codes `SUPPORT_BUNDLE_SECRET_LEFT` and `SUPPORT_BUNDLE_WRITE_FAILED` for `fluxctl explain`. Studio: **Home**, **Download support bundle** and Copy as fluxctl, backed by the new admin-only `POST /v1/support-bundle` (refused for a tenant-bound token). New dependencies of `fluxvm-core`: `regex`, `tar`, `flate2` (already in the lock file). Built and unit-tested on a Linux host; **not run against a live daemon or on macOS when this entry was written**; the redaction has documented gaps ([what it does not catch](docs/support-bundle.md#what-the-redaction-does-not-catch)).
Automatic Docker context. Unit-tested (pure meta.json and config.json writers, install/uninstall/status in a temp directory); checked against the real `docker` CLI in a temporary config directory on Linux with no engine running; **not run against a live FluxVM engine, on macOS, or with Docker Desktop**.

- New `fluxctl docker context install [--use] [--socket PATH]`, `uninstall` and `status [--json]`: a Docker CLI context named `fluxvm` pointing at the engine socket `fluxctl docker up` publishes, so `docker context ls` lists it and `docker --context fluxvm ps` works with no `DOCKER_HOST`. It never changes your current context unless you pass `--use`; it never touches a context with another name; unrelated `config.json` keys are kept; writes are atomic. A missing docker CLI is reported with the install hint, not as a failure.
- `fluxctl docker up` (and `supervise`, which calls it) now makes the context at its end and prints one line saying so; a problem there is a note, never a failed `up`.
- Studio: the Docker page has a "Docker context" card (state, plain-English summary, "Use FluxVM for docker" and "Start the engine" buttons that copy the fluxctl command) backed by the new read-only admin `GET /v1/docker/context`.
- New explain codes `DOCKER_CLI_MISSING`, `DOCKER_CONTEXT_UNWRITABLE`, `DOCKER_CONFIG_INVALID` (`fluxctl explain CODE`). See [docs/docker-engine.md](docs/docker-engine.md#docker-context-docker---context-fluxvm).
`fluxctl up`: one command from a fresh install to a running k3s cluster ([docs/up.md](docs/up.md)). Unit-tested with fakes (the host rules, the plan, the whole flow); **not run end to end, no VM was started, not run on a Mac, and the Studio card was not viewed in a browser when this entry was written**.

- New `fluxctl up [--dry-run] [--yes] [--json]` when there is no `fluxvm.toml` (with a stack file, services, `-f` or `--fleet` it is the stack `up` as before; the new flags are refused for a stack instead of ignored). It checks the host (OS and CPU, `/dev/kvm` or Apple Virtualization, disk, memory, required programs), reuses the daemon or starts the macOS LaunchAgent, creates the default single-server cluster with the same code as `kube cluster create default` (k3s downloaded and verified against the release's SHA-256 list into `~/.fluxvm/up-cache/`; a stopped cluster is started, a half-created one resumed), waits until it is healthy and prints the next three commands. On a healthy setup it changes nothing and says so. Every warning and block names its fix and a `fluxctl explain` code (existing codes: `NO_KVM`, `MISSING_BINARIES`, `LOW_DISK`, `LOW_MEMORY`, `DAEMON_DOWN`, `UNSUPPORTED_HOST`, `K3S_NOT_READY`, `CHECK_FAILED`).
- New read-only `GET /v1/up/plan` (schema 1) and a **Get started** button on the Studio Home page showing the same checklist with Copy buttons for `fluxctl up` and `fluxctl up --dry-run`.
- New pure module `fluxvm_core::up` (rules and plan); `kube cluster create`'s body is now `create_value`, shared with `up`.

- **guestkit pin repointed to the `v1` tag.** `packaging/guestkit.ref` and every workflow checkout named `v1.2.9`, a tag guestkit never published (its only tag is `v1`, on a commit whose `Cargo.toml` says 1.3.1, the version `Cargo.lock` records), so every CI job that checks guestkit out failed at checkout. `scripts/check-guestkit-pin.sh` now also accepts a major tag like `v1` (it must match the lock's major version; the checkout is still verified against the tag).

Gateway API from one command ([docs/gateway.md](docs/gateway.md#quick-start-one-command)). Unit-tested with a fake kubectl and loopback sockets; **not compiled by the author and not run on a live cluster when this entry was written**.

- New `fluxctl gateway expose SERVICE [-n NS] [--port N] [--host NAME] [--local-port N] [--cluster NAME | --kube-context CTX] [--yes] [--dry-run]`: installs Envoy Gateway if missing (one yes/no question; `--yes` skips it; no terminal and no `--yes` fails with the command to run), creates a GatewayClass if needed, an EnvoyProxy, a Gateway and an HTTPRoute labelled `app.kubernetes.io/managed-by=fluxctl-gateway`, waits for Programmed, forwards a free local port and prints the URL (`SERVICE.localhost`) with a `curl --resolve` fallback.
- New `gateway unexpose SERVICE` and `gateway list`; both only touch objects with that label.
- `gateway publish`: without `--port` it picks a free local port (real bind test) instead of failing on 8080, and when the forward dies because the proxy pod was replaced it finds the Service again and reconnects with a backoff instead of exiting.
- Plain-English errors with the next command for: kubectl missing, no reachable cluster, Envoy Gateway missing and declined, Service not found, port in use.

Gateway problems in the cluster health model ([docs/cluster-home.md](docs/cluster-home.md#gateways-problems-with-your-gateway-api-setup)). Unit-tested with fixtures; **not compiled when this entry was written**.

- New health codes `ENVOY_GATEWAY_NOT_INSTALLED` (only when Envoy-class Gateways or routes exist without the controller), `GATEWAY_NOT_PROGRAMMED`, `ROUTE_NOT_ACCEPTED`, `ROUTE_BACKEND_UNRESOLVED`, `BACKEND_NO_READY_ENDPOINTS`, with plain-English causes and command fixes for `fluxctl explain` (`explain --list` counts them). Stale conditions (`observedGeneration` behind `generation`) are "not yet reconciled", not failures.
- `fluxctl cluster status` and `fluxctl fix` read the Gateways of each `~/.kube/fluxvm-NAME.yaml` cluster (read-only; never the default kubeconfig) and report them as cluster items. New `fluxvm_core::health::{GatewayFacts, gateway_items, assess_with}`; additive `Cluster::facts` in `gateway/kube.rs`.

- Studio: a Gateways tab on the Kubernetes page (Gateways, listeners, attached HTTPRoutes, plain-English status, ready endpoint counts, "Copy as fluxctl") backed by the new read-only `GET /v1/kube/{cluster}/gateways` (`schema: 1`; an unreachable cluster is an `error` field with the next command). Parsing is unit-tested with fixtures; **not compiled, type-checked or rendered when this entry was written**. See [docs/gateway.md](docs/gateway.md#in-studio).
Docker-style interactive access to macOS instances ([docs/macos-containers.md](docs/macos-containers.md#interactive-access-exec--it-run--it-attach)). Unit-tested with fakes; **not run against a real macOS guest or a real terminal session when this entry was written**, and Studio has no button for it yet.

- `mac exec` gains `-i`/`-t` (`-it` for a shell or `top`), `-u USER`, `--print` (show the ssh command, run nothing), runs a login shell when no command is given, and exits with the command's own exit code. Without `-i`/`-t` it now allocates a terminal only when stdin and stdout are both terminals (it always forced one before), so piped output is clean.
- `mac run -it IMAGE [-- CMD]` (a shell in the new instance when there is no command) and `-u`. Refused with `-d` and with `--fleet`.
- New `mac attach NAME`: follow the console log live, read-only; `--cmd` follows the output of a `mac run -d` command over ssh.
- New `explain` codes `MAC_EXEC_NOT_RUNNING` and `MAC_GUEST_SSH_FAILED`; the messages carry the fix. No new transport: it is the same `ssh` as before (`run::ssh_to_code`, `run::ssh_argv`).

Live run on a Linux host (single-node k3s v1.37.2 in a QEMU/KVM guest, Envoy Gateway v1.10.0) found and fixed two bugs ([docs/gateway.md](docs/gateway.md#what-the-live-run-found)):

- `kube cluster create` on Linux failed with `no address on the private network card`: the unit script required the macOS-only `10.89.x.y` card. A guest without it now uses its default-route address and card for `--node-ip` and flannel (`UnitOpts.private_net`, set from the backend).
- `platform envoy-gateway` failed on k3s 1.37, which ships the standard Gateway API CRDs and an admission policy against experimental ones: the pinned manifest is applied (after its digest check) without its `*.gateway.networking.k8s.io` CRDs when the cluster already has them.

Gateway API built in ([docs/gateway.md](docs/gateway.md)), ported from Zyvor Setura 0.1.0. Unit-tested with loopback servers and a fake kubectl; **not compiled or run on a live cluster, and Envoy Gateway has not been run, when this entry was written**.

- New `fluxctl gateway publish GATEWAY --listener NAME [--dry-run]` (finds the one Envoy Service for the listener's port and runs `kubectl port-forward` on 127.0.0.1), `gateway explain URL` (one direct HTTP/1.1 GET reported as dns, tcp, tls, http and backend; `--address`, `--backend`, `--ca`, `--status`, `--timeout`, `--json`; the Host header and TLS name stay the URL's hostname; proxy environment variables are never read), `gateway check FILE` (JSON probes; exit 0 pass, 1 observed failure, 2 usage) and `gateway inspect ROUTE` (HTTPRoute conditions per parent with whether each is current, backend ports and ready EndpointSlice counts). Cluster selection: `--cluster NAME` (`~/.kube/fluxvm-NAME.yaml`) or `--kube-context`.
- New `fluxctl gateway demo apply|teardown|print`: the Setura demo fixture (namespace, GatewayClass, Gateway, an app pinned by digest, HTTPRoute). `--dry-run` prints the kubectl commands; a real run needs `--cluster`, `--kube-context` or `--yes`.
- New add-on: `kube apple platform envoy-gateway NAME` and `create --addons envoy-gateway` install Envoy Gateway v1.10.0 from its release `install.yaml`, pinned by SHA-256 like the other add-ons (the digest matches the one GitHub publishes for the asset), then wait for the controller. `fluxctl kube apple platform pins` lists it.
- New direct dependency `rustls-native-certs` (already in the lock file) for the probe's system trust roots.

One k3s lifecycle for Mac and Linux ([docs/kubernetes-unified.md](docs/kubernetes-unified.md)). Unit-tested; the Linux path has not been verified on a live host unless stated in the PR.

- `mac inspect --json` gains `state.health` and `state.expires_unix` (additive; golden `inspect.json` updated). Compose `build:` is supported, so the old "build is an error" test now checks `networks:` instead. The `mac-fleet apply` cheatsheet and tutorial lines take the inventory as a positional file, not `-f`.
- Fix: on Linux `fluxctl kube up` and `fluxctl docker up` waited forever for the guest's address (QEMU user networking has none). The VM request now carries a loopback-only ssh forward on a free port (new module `vm_net`, `Backend::{Vz,Qemu}`), which the existing endpoint lookup reads back for `wait_ssh`, ssh and the tunnels.
- `fluxctl kube cluster` is the one lifecycle (journal, pinned host keys, HA, upgrade, backup, recover); `kube apple` is an alias that prints a deprecation note. On Linux it uses the host's architecture (`k3s`, `sha256sum-amd64.txt`); `--servers N>1`, joining local nodes, `--workers`, `--rosetta` and `--install-agent` say they are Mac-only.

Linux: run an image as FluxVM's own container or as a microVM, behind one front door (`--runtime auto|container|vm`). The launcher was run live in a Debian 13 guest (rootless and root: namespaces, read-only root, seccomp, capabilities, exec, files, cgroup v2 limits, a transient systemd unit). The daemon path end to end, the systemd user manager, and everything on a Mac were **not** run; see [docs/linux-runtime.md](docs/linux-runtime.md#verification-status).

- New crate `fluxvm-ctr` and binary `fluxvm-container-run`: FluxVM's own Linux container runtime, shaped like systemd services and nspawn. Each container is a transient systemd unit (`systemd-run`, `--user` when rootless) with `Delegate=yes`, `MemoryMax`, `CPUQuota`, `TasksMax`, `IOWeight`, `Restart=`, `RuntimeMaxSec`; the launcher does mount/pid/ipc/uts/net (and user) namespaces, `pivot_root`, a read-only root option, dropped capabilities, `no_new_privs` and the seccomp filter. Without systemd as PID 1 the launcher manages the cgroup itself.
- New sandbox fields `runtime` (`auto|container|vm`), `trust` (`dev|trusted|untrusted|agent`), `allow_container_untrusted` and `container` (cpu_percent, pids, io_weight, net, capabilities, seccomp), the same on `fluxctl sandbox run`, MCP `sandbox_create`, and `[sandbox.container]` in config. `auto` gives dev/trusted a container and untrusted/agent a microVM and says why; `container` for untrusted/agent code is refused (HTTP 403) unless the operator sets `allow_untrusted` and the caller passes the flag. The default trust is `untrusted`.
- New `fluxctl sandbox run --print-unit` (renders the container as a systemd unit and the `systemd-run` command, runs nothing), `fluxctl sandbox inspect ID [--unit]` (`GET /v1/sandboxes/{id}/inspect`), `fluxctl sandbox runtimes` (`GET /v1/sandbox/runtimes`), and Linux runtime checks in `fluxctl doctor` (manager, cgroup delegation, rootless/AppArmor, seccomp, launcher, each runtime) with fix hints.
- Image pull and unpack reuse the existing registry and layer code; layers are unpacked once per digest and shared read-only. Exec, files, logs, TTL and delete use the existing sandbox surface.
- Not implemented, refused with a reason: `--runtime vm` for an OCI image on Linux backends (vz only so far), published ports, private networks, the egress allow-list, volumes, health checks and secrets for containers, non-root image users when rootless. Lazy image pulling, EROFS layers and snapshot-restored microVMs are documented as the next tier.
- `packaging/systemd/fluxvm.service` gets `Delegate=yes`, and the "failed to delegate cgroup controllers" warning now says how to fix it. New `deploy/apparmor/fluxvm-container-run` for rootless containers on Ubuntu 23.10+.

Cluster home: one plain-English health model for a cluster of Macs and Linux machines, with a one-step fix. Unit-tested with fixtures and fakes (model, planning, every fix action, the fleet probe on a fake ssh); **the fix actions were not run against a real stopped LaunchAgent, a real Linux unit, a fleet over ssh or a real pull** (see [docs/cluster-home.md](docs/cluster-home.md)).

- New module `fluxvm_core::health`: collects the checks of `doctor`, `mac doctor`, `mac host headless-check` and the `mac-fleet` probe, plus slots, disk, memory and backup age, into items with a severity, a plain-English message ("2 of 2 macOS slots are in use on mini-01"), the cause, and a fix (command or steps, `safe`, needs sudo / restart / login, changes a security setting). Versioned JSON, `schema` 1.
- New `fluxctl cluster status [-f INVENTORY] [--no-local] [--json]`: a green/yellow/red light per machine and for the cluster, room for N more VMs, macOS slots n of 2, disk and memory, last backup age, version and available update, and the next best action. (`fluxctl status` already exists as the host panel, so there is no alias.)
- New `fluxctl fix [--yes] [--dry-run] [--sudo] [-f INVENTORY]`: applies only safe fixes (start the stopped LaunchAgent, create a missing store directory, pull a missing image), prints the exact command for everything else, runs `sudo` only with `--sudo` and then only `systemctl start`, `modprobe` and `sysctl -w`, never changes FileVault, automatic login or the screen lock, and appends what it changed to `fix-log.jsonl`.
- New `GET /v1/cluster/health` on the daemon (the model for this node) and a **Home** page, now the first page of Studio (Overview moved to `#/overview`), with a "Copy as fluxctl" button per fix. Rebuilt `ui/node/dist`.
- `fluxctl explain` knows 27 cluster-health codes (`DAEMON_DOWN`, `LOW_DISK`, `NO_LOGIN_SESSION`, ...), listed with `--list` beside the API error codes.

A k3s-style front door to FluxVM's own fleet: `install.sh --server`, `install.sh --join URL` and `fluxctl cluster ...`, no Kubernetes needed ([docs/cluster-quickstart.md](docs/cluster-quickstart.md)). Tested against fakes (fake package manager, sudo, central and SSH transport; the real central in-process for the token and node API); **not run end to end on a real bare machine, a real Mac, real apt/dnf/sudo, a real booted VM or over real SSH**.

- `scripts/install.sh --server` (alias `--central` with no URL): installs the prerequisites after printing the exact list (qemu, `qemu-utils`, `cloud-image-utils`; apt, dnf, pacman, zypper; the package manager is asked to simulate first and the install is refused if it would remove or upgrade anything; one `sudo` prompt, `--yes`, `--no-deps`), adds the user to `kvm`, writes a per-user `state_dir`/`run_dir` config, starts the daemon and the new `fluxvm-central` service (systemd and OpenRC), downloads and sha512-verifies the Debian 13 cloud image (resumable), makes a one-hour join token (0600 file, never in an argument; printed once, only to a terminal), runs a boot-a-VM self-test (PASS, or FAIL with the exact fix) and prints Ready, the dashboard URL (`/console/`, with the `ssh -L` line) and the one join command.
- `scripts/install.sh --join URL`: the token comes from `--token-file`, `$FLUXVM_TOKEN` or stdin (a `--token` option is refused on purpose); enrolls through the existing per-node enrollment, runs the node agent as a service with `--label`/`--node-name`, waits until central accepts the node and prints Ready; idempotent; `--uninstall`; `--mirror URL --pubkey FILE` goes through `fluxvm-bootstrap`'s Ed25519 chain; macOS hands over to `fluxctl cluster join`. Optional `--with-k3s` and `--engine-image-url` (digest- and optionally signature-verified); `scripts/build-engine-image.sh` builds the pre-baked Docker image (**not run end to end; nothing is published**, so Docker VMs still install Docker with apt on first boot).
- New `fluxctl cluster init | join | nodes | token create|list|revoke | remove | add | addon k3s | selftest` (modules `cluster`, `cluster_remote`). It reuses central's existing enrollment and node API (no new server API), `fleet_client`, the node agent and the mac-fleet SSH transport; `cluster add user@host...` brings Linux hosts in over SSH with pinned host keys, remote scripts as pure functions with golden tests, a transport trait with a fake, and the join token on stdin only.
- `fluxctl doctor` now reports `cloud-localds` as **required** on Linux (it was optional) and prints the package names as the fix; the qemu binary follows the CPU.
- New `packaging/systemd/fluxvm-central.service` and `packaging/openrc/fluxvm-central`; the node-agent units take `LABEL_ARGS`; the package ships `share/install.sh`.

Cluster pairing, recipes and the cluster passport. Unit-tested with fakes and golden files; the pairing routes are tested in-process against the real enrollment code. **Not verified: mDNS discovery on a real LAN (only loopback), two real machines pairing, the Studio pages in a browser (UI bundles not rebuilt), any recipe against a real Docker engine, k3s cluster or GitHub.** Authentication code: no external security review.

- New `fluxctl cluster pair | pending | approve | deny` ([docs/cluster-pairing.md](docs/cluster-pairing.md)): a machine finds the fleet on the LAN (mDNS `_fluxvm-pair._tcp`, a small announcer and browser in `fluxvm-core`, no new dependency crate beyond `ring` and `socket2`, both already in the tree), shows a short code, and receives its node credential when an operator approves it. The credential is the existing `fvnc_` enrollment credential (`EnrollState::issue_paired` spends a single-use, single-name join token and revokes it), sealed to the machine's key (X25519, HKDF, AES-256-GCM) and delivered once. Requests are signed with the machine's ed25519 key, expire in 10 minutes, are capped and rate limited. `fluxvm-agent central --pairing [--pairing-name NAME]` turns it on (off by default; public routes `POST /fleet/pair/request` and `/claim`, operator routes `GET /fleet/pair/pending` and `POST /fleet/pair/{key}/approve|deny`).
- New `fluxctl recipe list | show | run | credentials | uninstall` ([docs/recipes.md](docs/recipes.md)): dev-database, website, ci-runner (macOS via `mac runner`, Linux container), registry, monitoring, layered over `kube add` and the Docker engine. Generated credentials are 0600 and never in argv or output.
- New `fluxctl cluster report [--format md|html|json] [--out FILE] [--serve]` ([docs/cluster-passport.md](docs/cluster-passport.md)): machines, versions, health, how to add a machine, back up, undo, logs and a contacts/notes field in one document; secrets are scrubbed in every format and tested.


Kairon on FluxVM's own Kubernetes. Unit-tested with golden files, captured `kubectl` JSON and a fake runner for `helm`/`kubectl`/`kaironctl`; the pinned chart renders and passes `kubeconform`; **no live install was done, `kaironctl selftest` was not run, and the `kaironctl` checksum check was not run against a real release (v0.10.6 had no published release assets, so it fails closed)** (see [docs/kairon-on-kube.md](docs/kairon-on-kube.md)).

- New `fluxctl kube kairon install|status|upgrade|uninstall|selftest` (module `kube_kairon`): installs the pinned Kairon chart 0.10.6 into the FluxVM-created cluster (evaluation profile; `--production` makes the webhook and migration Secrets in process and never prints keys), labels the nodes you name (`kairon.zyvor.dev/capable`, `backend.*`, `chip`, `memory-gib`), and runs health checks with a fix per failure (CRDs, controller, dashboard, node agent, webhook, Kairon nodes). The chart is refused unless `helm pull` reports the pinned registry digest; `upgrade` applies the CRDs first; `uninstall` keeps CRDs and Machines unless `--purge --yes`.
- `kube kairon selftest` runs `kaironctl selftest` (verified against the release's SHA256SUMS) only when a Ready, non-control-plane Kairon node (a FluxVM host) is registered, and otherwise says what to register.
- The Mac story is explicit: control plane in the k3s VM, Macs as Kairon nodes through `kairon-node`; `fluxvm-agent` is FluxVM's separate fleet registry.

The platform layer of `kube apple` (module files `platform`, `platform_cmd`, `suc`, `gitops`, `recipes`, `netpol`, `restore_all`, `pins`, plus `kube_cis`; see [docs/apple-k3s-platform.md](docs/apple-k3s-platform.md)). Unit-tested with golden generators and a recording fake for every remote step; **not run against a real cluster: no manifest was applied, no node restarted, no snapshot restored, no controller synced**. The pinned manifest digests were computed from the upstream release files but never applied.

- `kube apple create` takes `--registries-file`, `--embedded-registry`, `--harden cis` (`--psa-level`), `--addons default|minimal|metallb` and `--cilium`: the `kube addons` generators, written to a k3s drop-in and the nodes after the cluster is up, then a one-at-a-time restart; `kube apple platform apply NAME` does the same for an existing cluster (`--dry-run`, `--restart`).
- `kube apple doctor --cis` and `kube doctor --cis`: the read-only CIS profile audit folded into the doctor reports.
- `kube apple snapshot restore NAME SNAP --rejoin-servers [--from-node N] --yes`: restore on one server, move the other servers' etcd data aside and rejoin them one at a time, after checking that every server answers and the snapshot exists; prints the plan without `--yes`.
- `kube apple upgrade NAME --channel stable|latest|testing|vX.Y`: upgrade through the system-upgrade-controller (pinned, SHA-256-verified manifests) with downgrade and skew refusal, health check and an etcd snapshot first. The journal's recorded k3s version is not updated.
- `kube apple platform gitops flux|argo` (pinned install, deploy key from a mode-600 file sent on stdin, host keys from a file you verified), `platform metallb` (pool helper), `platform cert-manager`, `platform metrics-server`, `platform netpol` (baseline deny-all, DNS, same-namespace, named namespaces and CIDRs) and `platform pins`. `--manifest-file` installs a local copy that matches the pin or `--sha256`.

Host safety guards for the Mac (research backlog 2, 3, 4, 5, 8, 9, 10). Unit-tested on fixtures and fakes only; **not run on a live daemon, a locked or throttled Mac, a macOS update or a fleet** (see [docs/macos-host.md](docs/macos-host.md#host-safety-guards)).

- Saved VM state records the host macOS build; a restore on another build cold-boots from the snapshot's disk (or fails with `FLUXVM_RESTORE_ON_OS_UPDATE=refuse`). A restore from a locked session fails with a pointer to `fluxctl mac host headless-check`.
- `mac-fleet doctor` runs the Mac's `mac host headless-check` and `mac-fleet status` gains a SESSION column.
- `fluxvm-agent node` publishes an optional `health` object (session unlocked, sleep held, thermal limit, free disk, OS build) in its Apple capabilities; wire format backward compatible. Apple placement skips throttled or full-disk Macs and ranks a locked one last.
- New `vz` admission check refuses new VMs while `pmset -g therm` reports a CPU speed limit below 80%.
- Opt-in `FLUXVM_KEEPAWAKE_WHILE_RUNNING=1`: a `caffeinate` assertion only while a `vz` VM runs.
- `mac host status` shows `AutomaticallyInstallMacOSUpdates`; `headless-check` warns when it is on.


Mac fleet operations: clean shutdown, shared leases, richer status, aggregated listings, rolling upgrade, org warm pool, dashboards and alerts. Unit-tested with fakes only; **none of it was run against a real Mac, a real macOS guest, GitHub or Prometheus/Grafana** (see the "What is not verified" sections of the pages linked below).

- `fluxctl mac runner` stops cleanly on SIGINT/SIGTERM/SIGHUP: it deletes the guests and unregisters the runners it has in flight (a second signal exits at once), and at start it sweeps orphaned `fleet-*` guests and idle `fluxvm-*` runners left by a killed run (`--no-sweep` to skip). New module `mac_runner_life`; see [docs/mac-runner.md](docs/mac-runner.md).
- Fleet leases are now shared between the `fluxctl` processes of one machine (module `mac_fleet_lease`): an advisory `flock` guards `mac-fleet-leases.json`, leases of dead processes are dropped, and the runner's sweep leaves guests that another process's live lease claims. Single machine only, no first-come-first-served order; `FLUXVM_MAC_FLEET_NO_SHARED_LEASES=1` disables it ([docs/mac-fleet-scheduler.md](docs/mac-fleet-scheduler.md)).
- `fluxctl mac-fleet status --detail [--json]` adds drain state (with age), macOS guests, power, free disk, held templates and the headless checks of `mac host headless-check` per Mac (module `mac_fleet_status`); plain `status` is unchanged.
- `fluxctl mac ps --fleet [INVENTORY]` and `mac images --fleet [INVENTORY]`: the listings of every Mac in one table, or one JSON document (`hosts` with per-Mac errors plus `instances` / `images`, each row naming its Mac). Module `mac_fleet_agg`.
- `fluxctl mac-fleet upgrade --rolling [--drain-timeout S] [--health-timeout S]`: one Mac at a time, drain, wait for its VMs, upgrade, health gate (daemon up at the new version), resume; the first failure stops the roll and leaves that Mac drained. Module `mac_fleet_roll`.
- `fluxctl mac runner --org` warm pool: `--runner-group-name`, `--ephemeral-pool N` (ceiling, driven by the queue), `--queue-repo OWNER/REPO` and `--queue-scan [--scan-limit N]` read the queue from repositories because GitHub has no organisation-wide call; each start decision is logged. Module `mac_runner_pool`.
- Grafana dashboard `deploy/grafana/fluxvm-mac.json` and Prometheus rules `deploy/prometheus/fluxvm-mac-alerts.yaml` for the `fluxvm_mac_*` and `fluxvm_kube_apple_*` families ([docs/mac-integrations.md](docs/mac-integrations.md)). Validated as JSON and YAML only.

`fluxctl mac` made easy: a guided setup, friendlier errors, a cheatsheet and tab completion. Unit-tested with fakes (a fake environment for the quickstart, a fake source for completion); **not run against a real Mac, macOS guest or k3s**.

- New `fluxctl mac quickstart` (alias `setup`, module `mac_ux`): `mac doctor`, then a template (`--from DIR` or `--pull REF`; asks on a terminal), a hello-world instance (`--no-hello` skips), and `kube up` with `--k3s`. `--yes` and any non-terminal never prompt, `--dry-run` prints the steps, `--ignore-doctor` carries on past a failed check.
- `fluxctl explain` knows `MAC_SLOT_LIMIT` (409), `MAC_SESSION_LOCKED` (503), `SSH_HOSTKEY_MISMATCH`, `MAC_TEMPLATE_MISSING` and `MAC_DISK_FULL` (module `mac_errors`), each with causes and fixes; `explain 409` and `explain 503` show them with the API codes, and a failing quickstart step prints the matching hint.
- New `fluxctl mac cheatsheet [--json]`, and `fluxctl mac complete-script zsh|bash`: completion of image, instance and inventory-host names on top of `fluxctl completions` (the project's completion is clap's static one, so this is a small wrapper around a hidden `mac complete`).
- New [docs/tutorial-mac-fleet-k3s.md](docs/tutorial-mac-fleet-k3s.md): two bare Mac minis to a 2-node k3s.

`fluxctl mac` operations: enforced healthchecks, `supervise`, TTL and reaper, `run --verify`, compose extras, image usage, IPSW planning. Unit-tested with fakes; **never run against a real daemon, a macOS VM or launchd** (see [docs/macos-containers.md](docs/macos-containers.md#operations-health-restart-ttl-verify)).

- `HEALTHCHECK` is now run (over SSH): `mac health NAME`, `mac run --wait-healthy`, compose `depends_on: condition: service_healthy`; state in VM labels and `mac inspect` `state.health`.
- New `mac supervise` (`--once`, `--dry-run`, `--install|--uninstall|--status` LaunchAgent): enforces `--restart` policies with back-off, runs due healthchecks and reaps expired TTLs.
- New `mac run --ttl`, `mac reap [--all|--owner]`, `mac ttl`; every run is stamped with owner and creation time labels.
- New `mac run --verify` (and `FLUXVM_MAC_REQUIRE_SIGNED=1`): pre-flight signature check with the existing trust store.
- Compose: `build:` (runs `mac build`, `up --build`), `profiles:` with `--profile`/`COMPOSE_PROFILES`, `compose logs|exec|restart`, `-p/--project-name` on every subcommand; the 2-VM refusal counts selected services.
- `mac images --usage` (allocated and apparent size, last use), `allocated_bytes`/`last_used_unix` in `--json`, `mac image prune --keep-last N`.
- `FROM IPSW /abs/path.ipsw` parses; new `mac ipsw [latest|PATH]` validates and prints the unattended install order, marking what needs hardware. `mac build` still refuses IPSW bases.
- Fix: a debug (non-release) `fluxctl` overflowed its stack on every command. `main` was one 2,400-line async function whose unoptimized frame is about 3.9 MiB, and it built the clap tree (another 2 to 3 MiB of nested `augment_subcommands` frames) on top of that, past the 8 MiB main-thread stack. Parsing now runs in its own `parse_cli()` before the async runtime starts, so the two no longer stack. Release builds were not affected. Regression test: `crates/fluxctl/tests/stack.rs`.

`fluxctl mac host`: the Mac that runs FluxVM, as a server. Parsers tested on output captured from one Mac, decisions and apply paths on a fake host; the read-only commands were run on that Mac; **`keepawake install` and `tune --apply` were not run**.

- New `fluxctl mac host status | headless-check | keepawake install|uninstall|status | tune | rosetta` (module `mac_host`, see [docs/macos-host.md](docs/macos-host.md)). `status` reads `pmset`, `ioreg`, `fdesetup`, `defaults`, `system_profiler` and `df` without sudo.
  `headless-check` reports the unlocked-session requirement with an exact fix per finding. `keepawake` manages a `caffeinate` LaunchAgent (no sudo). `tune` only prints, unless `--apply --only NAME` names the `sudo pmset -a` changes to run.
  `rosetta` compares the runner's availability with the runtime file and prints the guest mount and binfmt steps. Research with dated sources and a 32-item backlog: [docs/apple-host-research.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/apple-host-research.md).
Mac integrations: MCP tools, lifecycle events, Prometheus metrics. Unit-tested with fakes only; **not run against a live daemon, a real macOS VM, a k3s node, an MCP client, a webhook receiver or a Prometheus** (see [docs/mac-integrations.md](docs/mac-integrations.md)).

- `fluxctl mcp serve` gains 10 tools (module `mac_mcp`): `mac_images`, `mac_ps`, `mac_build_dry_run`, `mac_compose_ps`, `kube_apple_list`, `kube_apple_status`, `kube_apple_snapshot_ls`, `kube_apple_logs` (reads, always offered) and `mac_run`, `mac_exec` (writes, only with `--allow-write`). Nothing prints to the protocol's stdout; no tool returns a token, kubeconfig, host key or an instance's environment, and `kube_apple_logs` withholds lines that look like credentials.
- New `fluxctl mac watch` and `mac events` (module `mac_events`): one lifecycle event per change of a macOS instance (`mac.instance.created|started|paused|resumed|stopped|failed|removed`, `mac.slots.full|free`) and, with `--kube`, of a `kube apple` node or cluster (`kube.apple.node.*`, `kube.apple.cluster.*`), carrying ids, names, images and `kairon.zyvor.dev/*` labels only. `--record-to DIR` appends them to the daemon's `events.jsonl`, so `/v1/events`, the SSE stream and `[[event_sinks]]` webhooks carry them.
- New `fluxctl mac metrics` (module `mac_metrics`): Prometheus text for instances by state, macOS slots used of 2, template store size and, with `--kube`, `kube apple` node readiness and etcd snapshot age; `--textfile` writes it atomically for node_exporter.
- `kube_apple` submodules are now `pub(crate)` so these modules can reuse the lifecycle and journal types.
macOS guests, "make it real" (research backlog items 1, 2, 3, 5, 6). Unit-tested with fakes and golden files; **none of it has been run against a real daemon or macOS VM**, and the acceptance script has not been run on hardware.

- New `scripts/test-mac-vz.sh`: a live acceptance script for `fluxctl mac` (import, `run --rm`, detach + `wait-ready`, `exec`, `ps`/`inspect` JSON, `cp`, stop/start, `commit`, `build`, `--queue`, `push`/`pull` to a local registry, `prune`). `--self-test` runs it against a fake `fluxctl` so CI can check the script itself.
- New `fluxctl mac doctor [--json]`: Apple silicon, macOS version, macOS VM slots, free disk, APFS and same-volume clone check, unlocked login session, daemon reachable, ssh key, FileVault, store location; each problem prints an exact fix and a failure exits 1.
- New `fluxctl mac wait-ready NAME [--timeout S] [--check CMD] [--json]`.
- `fluxctl mac run --queue [--queue-timeout SECS]` waits for a free macOS slot instead of failing with 409. Not first-come-first-served across several waiting clients.
- Stable, documented `--json` (schema version 1) for `mac run`, `ps` and `inspect`, pinned by golden files. **Changed:** `mac ps --json` now prints one object per instance with the contract keys; the daemon's raw record moved under each object's `vm` key. `mac run --json` is new.
A scheduler for the Mac fleet and GitHub Actions runners on it. Unit-tested with fake ssh and a fake GitHub only; **not run on a real Mac, a real macOS guest or GitHub**.

- New `fluxctl mac-fleet run`, `drain`, `resume`, `templates ls|distribute` and `fluxctl mac run --fleet`. Each Mac reports its free CPU, memory, disk, power and the templates it holds as `name:tag@digest`; placement is `apple_placement::score` plus a bonus for the exact digest, with labels, disk, AC power, drain and the 2-macOS-guest limit as hard filters that explain themselves. `--queue-timeout` waits for a slot, short in-process leases keep two placements from taking one slot, and the Mac's own daemon creates the guest (`fluxctl mac run --rm` over ssh). `templates distribute` has each Mac pull and then compares its digest with the pinned one.
- `mac-fleet apply --prune` removes FluxVM from Macs that the previous `apply` of that inventory listed and this one does not (opt-in; a Mac with running VMs is refused; VM data stays).
- Per-step timeouts: `--step-timeout` (default 1800 s) bounds every ssh call of every `mac-fleet` command; the new commands add `--timeout`, `--probe-timeout`, `--pull-timeout`. A call over its deadline is killed and reported as timed out.
- New `fluxctl mac runner`: one ephemeral macOS VM per GitHub Actions job using a just-in-time runner. The GitHub token comes from a 0600 file or stdin and the JIT configuration travels on ssh stdin, so neither is ever an argument or in a log; the guest is deleted after the job; never more than 2 guests per Mac. See [docs/mac-fleet-scheduler.md](docs/mac-fleet-scheduler.md) and [docs/mac-runner.md](docs/mac-runner.md). New modules `mac_fleet_sched`, `mac_fleet_run`, `mac_fleet_timed`, `mac_runner`.

macOS images: signing, licence guard, build cache, chunk reuse, labels, search and contents manifest for `fluxctl mac`. Unit-tested with fakes and mock registries; **not run against a real registry, Mac or macOS template**.

- `mac keys generate|ls|trust|untrust`, `mac push --sign`, `mac sign`, `mac pull --verify`, `mac verify`: Ed25519 signatures (the catalog's `fluxvm_core::signing`) over the manifest digest, attached as an OCI referrer, checked against a local trust store; a verified pull fetches the verified digest. Not cosign.
- `mac push` refuses well-known public registries unless `--i-have-checked-the-licence` / `FLUXVM_MAC_ALLOW_PUBLIC_REGISTRY=1`; the text calls itself unverified, non-legal advice about Apple's licence terms and stamps an annotation when overridden.
- `mac build` step cache (key = step hash chained from the parent digest, stored as intermediate templates), `--no-cache`, `mac cache ls|prune`, budget `FLUXVM_MAC_CACHE_MAX`.
- `fluxvm-image`: `vm_artifact::pull_with` + `PullOptions::seeds` reuse identical chunks from local images (format unchanged; `PullReport` gains `chunks_reused`, `bytes_reused`); `oci_manage::catalog` lists `/v2/_catalog`.
- `mac images --filter label=|reference=|source=`, `mac label`, `mac push --label`, `mac search REGISTRY [TERM]`, `mac sbom` / `mac image sbom` (file list with sizes and sha256). See [docs/macos-containers.md](docs/macos-containers.md).

Apple-silicon native k3s: `fluxctl kube apple`, a persistent ARM64 Linux VM per node. Unit-tested against a fake host only; **not run against real hardware** (no guest was booted, no real ssh, tunnel, etcd snapshot or multi-Mac join was exercised).

- New `fluxctl kube apple create|join|kubeconfig|tunnel|status|list|stop|start|persist|upgrade|backup|restore|recover|delete|logs` (module `kube_apple`, see [docs/apple-k3s.md](docs/apple-k3s.md)).
  `create` installs a k3s binary whose SHA-256 is checked on the Mac and again in the guest (or uses a preinstalled service), pins an SSH host key generated on the Mac before the guest boots, and
  journals the cluster before any VM exists so a failed run resumes with the same command. `join` adds a VM per node on the cluster's private network; the token goes to the node on stdin and is never
  printed, put in an argument, the journal or an error message; a node that fails to join is removed again. `join --url --token-file` joins a cluster owned by another Mac.
- `upgrade` swaps the binary server-first with a pre-upgrade backup, refuses downgrades and skipped minor releases, waits for each node to be Ready at the new version and rolls a failed node back.
  `backup`/`restore` save the SQLite or embedded-etcd datastore as a private, checksummed archive and verify it before stopping anything. `persist mark|verify|cycle` proves data survives a stop/start.
  `snapshot save|ls|delete|prune|pull|restore` wrap `k3s etcd-snapshot` for `--embedded-etcd` clusters (names validated, pulled files private and checksummed). Agents join with a separate agent token sent on stdin (`--agent-token-file`), so no token is in cloud-init or on a command line.
  `recover` repairs the journal from VM ownership labels (adopts, relabels, reports orphans, never touches another owner's VMs). `status` exits non-zero when unhealthy and flags version skew.
- `fluxctl kube apple` HA and day-2 (the "ideas not done" of the first cut), in `crates/fluxctl/src/kube_apple/`. Unit-tested against the fake host (and the failover forwarder over real loopback sockets); **none of it was run on real hardware**.
  - `create --servers 3` (odd, up to 7; implies embedded etcd): servers join one at a time, a failed join is finished by running `create` again, shared server flags (`--cluster-cidr`, `--service-cidr`,
    `--cluster-dns`, `--cluster-domain`, `--disable`, `--secrets-encryption`) are journalled and written into every server's unit and compared again by `doctor`. Stable endpoint: `--endpoint proxy` (default; a
    failover TCP forwarder on the Mac over a pinned-host-key ssh tunnel per server) or `kube-vip` (`--vip`, a static pod on every server). The kubeconfig gets one context per server. `status` reports lost quorum.
  - `token rotate --agent|--server`: new values made on the Mac, sent on stdin, servers first one at a time; no token in an argument, script or the journal. `snapshot schedule` sets cron, retention, compression and an
    S3 target on every server (S3 keys only from a mode-600 file or `AWS_*` environment, on stdin into a root-only drop-in; never in argv, the journal or messages), plus `--show` and `--reset`.
  - `remove NAME NODE`: refuses to break etcd quorum or remove the only server, then cordon, drain, stop k3s, delete the node object (k3s drops the etcd member), delete the VM, update the journal; `--force` for a dead node.
  - `tunnel --install-agent|--remove-agent|--agent-status|--foreground`: a LaunchAgent (`dev.zyvor.fluxvm.k3s-tunnel.NAME`) that keeps the tunnel, or the multi-server forwarder, up.
  - `rebuild NAME [--accept-host-keys]`: writes a new journal for a lost one from the ownership labels and the guests, and lists what cannot be recovered (the creation-time host-key pins, the published digest, VM sizing).
    `doctor NAME`: quorum, shared-flag drift, endpoint, LaunchAgent, snapshot schedule/age/offsite, token age, each with its fix.
  - New `scripts/test-kube-apple.sh` hardware acceptance script with an offline `--self-test`.
Several Macs as one fleet from one command line. Unit-tested with a fake ssh transport only; **not run against a real Mac**.

- New `fluxctl mac-fleet up|add user@host...`, `apply inventory`, `status`, `exec`, `upgrade`, `remove`, `doctor`. Over the system `ssh`
  (`BatchMode=yes`, host keys pinned with `StrictHostKeyChecking=yes` unless you pass `--accept-new-hostkey`) it checks each Mac (Apple
  silicon, macOS 14+, disk, console session, FileVault and auto-login caveats), installs a pinned, SHA-256-verified release package (`--sha256`
  to pin the hash too, `--release-base` for a mirror, `--via brew`), starts the daemon LaunchAgent, enrolls the node with a join token, and with
  `--k3s` installs the `kube agent` LaunchAgent that creates and keeps a k3s guest. The token goes over ssh stdin to a 0600 file on the Mac, is
  deleted there once the node has enrolled, and is never an argument, never in a script and scrubbed from output. Macs run in parallel
  (`--jobs`), each with its own result; one failure does not stop the rest, and re-running converges. `--dry-run` prints every ssh command.
  Remote commands are pure functions with golden tests in `crates/fluxctl/src/mac_fleet_golden/`. See [docs/mac-fleet-quickstart.md](docs/mac-fleet-quickstart.md).
- **`fluxctl kube addons`: generated k3s configuration.** Pure generators (golden-tested) for `/etc/rancher/k3s/config.yaml`: bundled add-on
  toggles (Traefik, ServiceLB, local-path, metrics-server, CoreDNS), a Cilium-ready config, node labels/taints/kubelet reservations, Secrets encryption and a CIS profile with its PSA, audit and
  sysctl files; a Traefik `HelmChartConfig` and ServiceLB pool labels, `secrets-encrypt` status and guarded key rotation, a read-only CIS settings check; `registries.yaml` mirrors/credentials/TLS, the embedded (Spegel) mirror and airgap image preload; kubeconfig merge/rename into `~/.kube/config`; a host preflight
  (RAM/CPU/disk, time sync, ports, cgroup, Apple VZ limits); a virtiofs `hostPath` PV recipe; Rosetta-for-amd64 guidance. Prints by default; `--ssh`
  writes over the user's ssh. Does not create or manage clusters. Unit-tested only, not run against real hardware. New modules `kube_addons`,
  `kube_harden`, `kube_registry`, `kube_kubeconfig`, `kube_preflight`, `kube_recipes`, `kube_ingress`, `kube_secrets`. See `docs/apple-k3s-addons.md`.

macOS image store, the first part of a Docker-style workflow for macOS guests. Unit-tested only; not run against a real registry or VM.

- New `fluxctl mac images|pull|push|tag|rmi|import`: a local store of macOS templates (`~/.fluxvm/mac-images` or `$FLUXVM_MAC_STORE`, with an
  `index.json`) that pulls and pushes them as OCI artifacts. Several tags can share one directory, and the files are deleted with the last
  tag. `push` needs a registry reference; credentials come from `FLUXVM_REGISTRY_USER` / `FLUXVM_REGISTRY_PASSWORD`. `import` uses APFS clones.
  `mac run [--rm]`, `ps`, `rm` and `exec` start and manage macOS VMs cloned from an image (needs the daemon; a 409 reports the 2-guest limit, a 503 the locked session). `mac build --dry-run` checks a Macfile and prints its plan. `mac build -t NAME[:TAG]` now runs it: a throwaway instance is cloned from the `FROM` template, `RUN` goes over SSH as the `USER` and `COPY` over scp, then the instance is stopped, stored as the new template and deleted; any failure deletes it and names the failing step. `SNAPSHOT` and `FROM IPSW latest` are refused. Step order and failure cleanup are unit-tested with a fake host; **live execution against a macOS guest is not verified**. See [docs/macos-containers.md](docs/macos-containers.md).

Linux installs across distributions. Unit-tested only (fake `os-release`, fake `id`/`uname`); not run on a real host of each family.

- `install.sh` detects the Linux family from `/etc/os-release` (Debian, RHEL, Arch, SUSE; Alpine is recognised as musl and refused with a clear
  message), prints, or as root runs, the family's command for the two runtime libraries, and warns about glibc older than 2.35 (RHEL 9).
- `install.sh --service` on Linux now sets up systemd **or OpenRC** (as root; otherwise it prints the exact `sudo` commands and runs none).
  It never overwrites an existing `/etc/fluxvm.toml`. `--agent --central --node-name --advertise-url --token-file` also install the fleet node
  agent as a service; the token goes to `/etc/fluxvm/agent.token` (0600) and is passed as a file path. `--detect` prints what was found.
- New `share/openrc/fluxvm` and `fluxvm-agent` init scripts in the Linux package (untested on a live OpenRC host).


- New `scripts/stack-check.sh` (read-only): checks the FluxVM + Kairon + Veyron stack on one Mac layer by layer (daemon, unlocked session,
  Kubernetes API, Kairon CRDs, this Mac as a Node, kairon-node health, Veyron) and prints a fix for each failure. `scripts/test-stack-check.sh`
  tests it offline with fake `curl`/`kubectl`/`fluxctl`.
LaunchAgent hardening for Kubernetes and Docker on a Mac. Unit-tested only; not yet run against a live cluster.

- `fluxctl kube agent install` and `docker agent install` write the Homebrew `opt/` path of `fluxctl` (via `stable_exe`), so a
  `brew upgrade` no longer leaves the agent pointing at a deleted Cellar directory.
- Both agents' plists set `ProcessType=Interactive`, as the `dev.zyvor.fluxvm` service agent does.
- New `fluxctl kube agent status` and `fluxctl docker agent status` (installed, loaded, state, pid, last exit code, as JSON).
- `kube agent install --restart always|on-failure` and `--throttle-secs N` set how launchd restarts the supervisor.
- `kube agent install` refuses when a `kube supervise` for that cluster is already running outside launchd (it holds the
  per-cluster lock), instead of starting a second one.
- `fluxctl doctor` checks every `dev.zyvor.fluxvm*` LaunchAgent (daemon, kube, docker, vmnetd, usbd) for a binary that no
  longer exists, and warns about an installed agent that is not loaded.
- `kube supervise` no longer tries to wake a sleeping cluster while the Mac is locked or nobody is logged in (a Virtualization.framework
  restore needs an unlocked session). It holds the cluster asleep, says why once, and wakes it when the Mac is usable again.
  Applies to both the working-hours wake and the wake-on-first-connection. Unit-tested only.
- New `scripts/test-kube-vz.sh`: boots a throwaway k3s cluster in a VZ VM and checks checkpoint/diff/timeline, trim, git, host,
  `--rosetta`, `supervise --active` (sleep and wake-on-connect) and, with `--agent`, the LaunchAgent. Written, **not yet run**; it needs
  an unlocked Mac. On a real Apple Silicon host, `docker agent status`, `kube agent status` and `doctor` ran correctly against live launchd.
- New `fluxctl node-agent install|uninstall|status`: runs `fluxvm-agent node` as its own LaunchAgent (`dev.zyvor.fluxvm-agent`), with the
  token from `--token-file` (never in the plist) and automatic `kairon.zyvor.dev/{backend.vz,chip,memory-gib}` labels. The macOS tarball and
  the Homebrew formula now include `fluxvm-agent`, and the release smoke test checks for it. Unit-tested only.
- The vmnetd and usbd helper plists log to `~/Library/Logs/fluxvm-{vmnetd,usbd}.err` instead of `/tmp`; the install scripts fill in the home directory.


- **Fleet anti-affinity and topology spread; opt-in reschedule after heartbeat loss.** `POST /fleet/vms` accepts `antiAffinity`
  (`{group, mode}`) and `topologySpread` (`{key, maxSkew, mode, group}`), `required` or `preferred`, applied to automatic placement
  (new `central_placement.rs`; the ledger remembers group membership). Heartbeat loss never rescheduled anything before; it still does not
  unless `FLUXVM_AUTO_RESCHEDULE_GRACE_SECS` is set on central, and then only for nodes that advertised `self_fence:F`
  (`FLUXVM_NODE_SELF_FENCE_SECS`, new `node_fence.rs`) once their heartbeat is older than `F` plus a margin. Additive and off by default.
  See `docs/fleet-affinity.md`.
- **Outbound event webhooks.** `[[event_sinks]]` in the host config POST each event to a URL, signed `X-Fluxvm-Signature: sha256=` (HMAC-SHA256
  over `timestamp.body`, secret read from `secret_file`), with a bounded queue per sink, retries with backoff, a dead-letter file and an SSRF guard
  (link-local and metadata addresses refused unless allow-listed; redirects not followed). New `fluxvm_api::event_sinks` and
  `EventSinkConfig` in `fluxvm-core`. Additive. See `docs/event-webhooks.md`.


- **Instancetypes and preferences.** KubeVirt-style named classes: an *instancetype* is a versioned size class (vCPUs, memory, optional hotplug
  ceilings, hugepages, CPU model, net/block limits) and a *preference* is a bundle of device defaults (disk bus, NIC model, Secure Boot, TPM, firmware).
  A create body (or `fluxctl create --instancetype NAME[:VERSION] --preference NAME`) may reference them. An instancetype owns the fields it defines, so a
  body that also sets `vcpus` or `memory_mib` is a 400 naming every clash; a preference only fills in what the spec leaves unset. The resolved values are
  written into the VM's own spec, so later edits or deletes of a class never change existing VMs, and a snapshot of what was applied or skipped is kept in
  the VM's workspace (`GET /v1/vms/{id}/instancetype`) with `fluxvm.io/instancetype` / `fluxvm.io/preference` labels. `small`, `medium`, `large` and
  `memory-optimised` (and `linux`/`windows` preferences) ship built in; storing a class of the same name and version overrides one. New
  `fluxvm_core::instancetype`; `/v1/instancetypes[/{name}]`, `/v1/preferences[/{name}]` (reads for every role, writes admin); `fluxctl instancetype|preference
  ls|get|create|rm` (remote or local); `fluxctl vm-spec check` resolves the selectors against the built-ins and reports clashes. The NIC model and the CPU model
  (outside Firecracker) are recorded but not yet applied, because the VM spec has no such settings. Additive: a body without the new keys behaves as before.
  See `docs/instancetypes.md`.
- **Backup chain verify and test-restore.** `fluxctl backup-verify verify` re-reads a changed-block-tracking chain in object storage (every manifest down to
  the full backup, every layer: stored size and SHA-256, decrypting first when a key is given) and checks parent links, sequences, chain id, key layout and
  that every disk is present in every layer set, without restoring; all problems are reported, not just the first. `backup-verify test-restore` also
  restores the chain into a scratch directory and runs `qemu-img check` and `info` on the result (qcow2 header and virtual-size checks when `qemu-img`
  cannot be run). Scheduled `backup-verify job`s, modelled on Proxmox Backup Server verify jobs, run in the daemon with `ignore-verified` / `outdated-after`
  so only new or stale chain points are re-read; S3 credentials and keys are named by environment variable and never stored. Each result is a
  `backup.verify` / `backup.test_restore` event (`result=ok|failed`) and the CLI exits 3 on a problem. New `fluxvm_backup_s3::verify`
  (and an in-memory `MemStore` for tests) and `fluxvm_scheduler::backup_verify`. Additive. Not exercised against a real S3 service. See `docs/backup-verify.md`.

- **`fluxctl image push` / `image pull-disk`: VM disk images as OCI artifacts.** Pushes one raw or qcow2 disk to any OCI registry as a one-layer
  image manifest (`artifactType application/vnd.fluxvm.disk.v1`, layer `application/vnd.fluxvm.disk.layer.v1.<raw|qcow2>`, config with architecture,
  format and virtual size), like KubeVirt's containerDisk but pure Rust. The file is streamed (hashed first so an existing layer is skipped, then
  sent in chunked `PATCH` uploads), Basic/Bearer auth asks for push scope, and the registry's `Docker-Content-Digest` must match. `pull-disk` checks
  the manifest (when pinned), config and layer digests and size before the file appears. New module `fluxvm_image::oci_push`; credentials are
  `FLUXVM_REGISTRY_USER` / `_PASSWORD` as for `vm-image`. Additive. See `docs/oci-disk-images.md`.
- **Guest operations over the QEMU guest agent.** `fluxctl vm guest info | ssh-key add|rm|ls | set-password | time-sync` and the matching
  `GET /v1/vms/{id}/guest/info`, `GET|POST /v1/vms/{id}/guest/ssh-keys` (+ `/remove`), `POST .../guest/password`, `POST .../guest/time-sync`
  routes (admin for everything that changes the guest or lists keys; `info` is readable). New typed wrappers in `fluxvm_image::qga` for
  `guest-get-osinfo`, `-fsinfo`, `-users`, `-host-name`, `-time`, `-vcpus`, `-memory-blocks`, `guest-set-time`, `guest-set-user-password` and the three
  `guest-ssh-*-authorized-keys` commands. Passwords are base64 on the wire, read only from stdin or a file by the CLI, and never logged, echoed or put
  in an error. Needs `qga.enabled` and a running guest. Automatic clock resync after resume/restore is not wired yet (follow-up). Unit tests drive a mock
  QGA socket; no real guest agent was exercised. See `docs/guest-ops.md`.

- **VM lifecycle resilience: `run_strategy`, `on_crash`, `power_schedule`.** Three optional `CreateVmRequest` fields (all unset by default, which keeps
  today's behaviour). `run_strategy` (`Always`, `RerunOnFailure`, `Manual`, `Halted`) makes `reconcile()` restart a VM whose hypervisor process died
  without a stop request, with exponential backoff (5 s doubling to 5 min) and a crash-loop cap (5 restarts without a 10-minute stable run, then the VM
  is marked Failed); `Halted` also skips autostart. QEMU `on_crash` (`restart`, `poweroff`, `pause`, `coredump-if-existing`) adds a pvpanic device, an
  i6300esb watchdog, `-action` policy and a dedicated event monitor, and records `GUEST_PANICKED`/`WATCHDOG`/guest `SHUTDOWN` events. `power_schedule`
  (or labels `fluxvm.io/power-start`/`power-stop`) starts and stops a VM from UTC cron expressions. Events go to `events.jsonl` (`vm.exited`,
  `vm.restart-scheduled`, `vm.restarted`, `vm.crash-loop`, `vm.guest-panic`, `vm.watchdog`, `vm.power-schedule`). New modules `fluxvm_scheduler::{supervisor,
  power_schedule}`, `fluxvm_qemu::crash_watch`, `fluxvm_core::lifecycle`; the decision logic is pure and unit-tested. Not exercised against a real VM
  crash (the build host has no KVM). See `docs/run-strategy.md`.

- **`fluxctl image`: OCI registry management.** `inspect` (manifest or index, config, layers, sizes, platforms, annotations), `tags` (follows `Link`
  pagination), `tag` (retag a manifest, bytes unchanged), `rm` (delete by digest only; a registry that forbids it gets a clear error), `referrers` (OCI 1.1
  referrers API with the `sha256-<hex>` tag-schema fallback), `attach` (publish an SBOM or attestation as an artifact whose `subject` is the target, updating
  the fallback index when the registry does not) and `index create` (multi-arch OCI index with platforms read from each manifest's config). JSON by default,
  `-o table` for text. New module `fluxvm_image::oci_manage`, tested against an in-process mock registry. Additive. See `docs/oci-registry-tools.md`.



- **`fluxctl doctor` checks four more Linux host settings.** `cgroups` (a unified cgroup v2 hierarchy with the `cpu memory io pids cpuset` controllers
  the VM cgroups delegate; without them CPU, memory and I/O limits are not enforced), `net devices` (`/dev/net/tun` for tap networking, `/dev/vhost-net`
  for the kernel data path), `ip forwarding` (`net.ipv4.ip_forward` for NAT'ed tap and namespace networks) and `open files` (the soft `RLIMIT_NOFILE`;
  warns below 4096). All four are warnings with the command that fixes them, never failures, so the exit code does not change on a host that passed
  before. Each rule is a pure function with unit tests. See `docs/troubleshooting.md`.
- **`fluxctl explain`: what an API error code means.** `fluxctl explain NOT_FOUND` (also `rate-limited`, an HTTP status such as `428`, or part of a
  name such as `required`) prints the code's meaning, usual causes and what to do; `--list` shows every code, `--json` is machine-readable, an unknown
  code exits 1 with a `did you mean`. The table is the new `fluxvm_core::error_codes`, and a `fluxvm-api` test fails when the API can send a code
  the table does not explain. Offline; additive. See `docs/api.md#errors`.
- **`fluxctl vm-spec check`: lint a VM spec before creating the VM.** `CreateVmRequest` is parsed leniently, so a misspelled key (`memory_mb`) is dropped
  and the default used, settings of another backend are ignored, and some rules only fail at create time or when the VMM starts. `fluxctl vm-spec check
  spec.json [--offline] [--strict] [--json]` reports unknown keys with a `did you mean`, values the daemon refuses (`max_vcpus` below `vcpus`, balloon with
  hugepages, NUMA that does not add up, malformed VFIO ids, a security profile off QEMU, Firecracker without a kernel, duplicate or malformed port forwards,
  relative guest paths), qemu-only or Firecracker-only settings on the wrong backend, and (unless `--offline`) image, kernel and shared-folder paths that do
  not exist, each with its key and a fix. Exits 1 on an error (and on a warning with `--strict`). New module `fluxvm_core::spec_lint` (calls the model's own
  `validate_balloon`/`validate_numa`/`validate_vfio_devices`; a test keeps its key list equal to the `CreateVmRequest` fields and lints every shipped example
  spec). Reads the file only; nothing is started. Additive. See `docs/operations.md`.
- **`fluxctl what-if`: offline network-policy simulator.** `fluxctl what-if policy.json --probe tcp://10.0.0.5:443` says whether a hypothetical
  connection would be allowed and which rule decides (deny_udp, deny_cidrs, allow_icmp, default_allow, allow_cidrs/allow_ports, audit_mode), following
  the order of the TC program. `--against new.json` (with `--probe` and/or `--auto`, which tests the edges of every CIDR) lists the connections a policy
  change flips. It also lints the policy (malformed CIDRs and port rules exit 1; dead allow entries, `audit_mode`, unknown keys, wildcard FQDNs warn).
  New module `fluxvm_network::policy_sim`; reads files only, needs no daemon, root or eBPF. Additive: nothing existing changes. See `docs/network-policy.md`.
- **`fluxctl config check`: lint a host config file.** The daemon loads its config leniently (unknown keys ignored, every field defaulted), so a
  misspelled or misplaced key silently keeps the default and some combinations quietly drop a protection (`tls.client_ca` without `tls.cert` means client
  certificates are not required). `fluxctl config check [FILE] [--offline] [--strict] [--json]` reports unknown keys with a `did you mean`, values that cannot
  work and weakened settings across listen/TLS/auth/policy/sandbox/procbox/dataplane/jailer/catalog, each with its key and a fix, and exits 1 on an error.
  Reads the file only and never prints a secret. New module `fluxvm_core::config_lint`; unit tests lint every shipped example config. Additive. See `docs/operations.md`.
- **`fluxctl exec-policy check`: preflight a per-exec confinement policy.** `fluxctl exec-policy check policy.json [--abi N] [--json]` lints the policy
  JSON (shell or loader unreachable so the command cannot start, writable system directories, `any` TCP rules, `allow_udp`, `seccomp: null`, `best_effort`
  fail-open, unknown fields that the parser silently ignores) and prints, for each Landlock ABI 0-7, whether a strict guest runs or refuses it and which
  protections are not enforced. Offline. New module `fluxvm_guest_protocol::exec_preflight`; `crates/fluxvm-scheduler/tests/exec_preflight_matches_procbox.rs` checks
  it against `fluxvm_procbox::landlock::plan` over every policy shape and ABI so the two cannot drift. The guest agent and wire protocol are unchanged. See `docs/guest-exec-policy.md`.

- CI: every workflow that ran a bare `sudo apt-get update && sudo apt-get install ...` (35 call sites in 31 workflows, including `flight-recorder`, `topology-intelligence`, `memory-boot-profiler` and the second job of `ci.yml`) now goes through `scripts/ci-install-apt-deps.sh`, so the `zyvor-build-c` to `-f` runners that refuse `sudo apt-get` pass when the packages are already present and otherwise fail with the fix. The privileged host steps of `quiclb-smartnic`, `scx-vm-scheduler` and `xdp-tcp-intelligence` now pass `PATH`, `CARGO_HOME` and `RUSTUP_HOME` through `sudo` like #746. `topology-intelligence` installs `util-linux` directly (there is no `taskset` package).
- **Tarball-only cleanup.** Removed what #739 left behind: the `deb`, `rpm`, `bootstrap-pkg`, `systemd-deb` and `systemd-rpm` jobs of
  `packaging-checks.yml`, `scripts/package-linux-pkgs.sh`, `packaging/nfpm.yaml`, `packaging/deb/`, `scripts/test-deb.sh`,
  `scripts/test-rpm.sh` and `scripts/e2e/bootstrap-pkg.sh` / `systemd-deb.sh` / `systemd-rpm.sh` (and their suites in
  `scripts/test-release-e2e.sh`). `make-release-manifest.sh` lists tarballs only. `fluxvm-bootstrap` has one install mode, tarball:
  `INSTALL_MODE=deb` or `rpm` now exits with an explanation instead of failing later with "has no deb for <arch>".
  `scripts/test-bootstrap.sh` covers both. Docs updated. The packages of releases up to 0.4.21 are unaffected.

- Docs and comments, aligned with what merged after 0.4.21 (#739 to #747): the remaining `deb`/`rpm` text in
  `packaging/bootstrap.conf.example`, `deploy/cloud-init/fluxvm.yaml` (now `INSTALL_MODE=tarball`), `scripts/make-release-manifest.sh` and
  `scripts/package-linux-pkgs.sh` (comments only); a "Runner prerequisites" section in `docs/DEVOPS.md` and a CONTRIBUTING pointer
  (`scripts/ci-install-apt-deps.sh` and the packages it checks, `zyvor-build-c` to `-f` refusing `sudo apt-get`, `PATH`/`CARGO_HOME`/
  `RUSTUP_HOME` through `sudo`, the `has()` helper in `scripts/test-microvm.sh`); the mTLS identity rule in `docs/operations.md` and
  `docs/host-hardening.md`. The Homebrew formula is at 0.4.21 (#740).
- **Releases are tarball-only.** The release workflow no longer builds, verifies or attaches `.deb` and `.rpm` packages, and
  `fluxvm-bootstrap.sh` defaults to tarball mode. Releases up to 0.4.21 carry the packages. The packaging scripts stay in the tree.
- Docs: brought in line with 0.4.21 and the tarball-only releases. `docs/linux-package.md` (tarball install steps instead of the
  `.deb` ones, what a release attaches, the release jobs, upgrading including a package-to-tarball move, the `.deb`/`.rpm` sections
  labelled as remaining scripts, the guestkit pin check with its `Cargo.lock` drift step and `CHECK_GUESTKIT_PIN_SKIP_CARGO`),
  `docs/auth-oidc-mtls.md` (certificate field mapping, when it applies, the proxy opt-in, upgrade notes), `docs/vsock-agent.md` (pre-auth
  limits table, `get-file`, timeout clamp), `docs/fleet-install.md`, `docs/install.md`, the full `[policy]` key table and the tool-path keys in
  `docs/operations.md`, `config.example.toml` (`tls.trust_proxy_headers`, the `[sandbox]` keys that sat under `[sandbox.procbox]`),
  and corrections to CLI examples (`pool create --spec`, `agent run`, `disk list`) and the crate map.

## 0.4.21 (2026-11-12)

- **Security: mTLS identity is now taken from the verified client certificate.** Previously the actor, role and tenant came
  from the client-supplied `X-Client-Cert-CN` / `-Role` / `-Tenant` headers, so any holder of a certificate accepted by
  `tls.client_ca` could send `X-Client-Cert-Role: admin` and get admin. When `fluxctl serve` terminates mTLS it now derives
  the identity from the peer certificate (CN; role from an `OU=fluxvm-role=admin`; tenant from `OU=fluxvm-tenant=<name>`) and
  ignores those headers. They are honored only with the new opt-in `tls.trust_proxy_headers = true` (default off), for a
  proxy that terminates mTLS. **Compatibility:** direct-mTLS clients that relied on the role header need an
  `OU=fluxvm-role=admin` certificate; proxy deployments must set `trust_proxy_headers = true`. See `docs/auth-oidc-mtls.md`.
- **Guest agent hardening.** The agent read a request line with no size limit or timeout before checking the token, so any
  vsock peer could exhaust guest memory or hold a thread forever. The pre-auth line is now capped at 64 KiB with idle and
  total read timeouts; a longer line (file upload, up to 64 MiB as base64) is read only after its leading token
  authenticates, up to a named cap. Also fixed: `exec`/job timeouts near `u64::MAX` panicked the thread that enforces
  them (a job stayed `running` forever, unreaped); `get-file` hung on a FIFO and read `/dev/zero` until out of memory.
  See `docs/vsock-agent.md`, "Request limits".
- **`Cargo.lock` refreshed for guestkit v1.2.9** (it still pinned evtx 0.15.1 while guestkit needs 0.12, and the mTLS change added
  dependencies without a lock update), so `--locked` builds pass again; `scripts/check-guestkit-pin.sh` now also fails on lock drift.
- Docs: current-release references updated to 0.4.21, Linux `.deb`/`.rpm`/tarball install steps, a "Releasing: the guestkit pin"
  section in `docs/linux-package.md`, and a warning that mTLS identity headers are client-supplied
  (`docs/auth-oidc-mtls.md`).

## 0.4.20 (2026-11-11)

First release with Linux packages since 0.4.18. **0.4.19 was published without them**: both Linux package jobs
failed the guestkit pin check (`packaging/guestkit.ref` pinned v1.2.6 while `Cargo.lock` recorded guestkit 1.2.9).

- **guestkit pin bumped to v1.2.9** in `packaging/guestkit.ref` and every workflow checkout, so the pin check
  passes and the Linux release can build.
- **Release tags no longer start eight CI workflows** (`afxdp-fastpath`, `memory-boot-profiler`, `quiclb-smartnic`,
  `scx-vm-scheduler`, `secure-containers-set18`, `topology-intelligence`, `vmm-guard-qos`, `xdp-tcp-intelligence`),
  which had filled every runner and left the release's `plan` job queued behind them.
- No runtime changes since 0.4.19.

## 0.4.19 (2026-11-11)

- **Agent PTY tickets match kube exec-ticket.** `POST …/pty-ticket` now also returns `path` (`/console/pty/{ticket}`)
  so native clients build one WebSocket URL shape. Agent PTY resize accepts both nested
  `{"resize":{"cols","rows"}}` and flat `{"cols","rows"}` (same as kube pod shells).
- Experimental KVM density work on main (skeletons / design notes): userfaultfd demand-paged restore
  (`FLUXVM_KVM_UFFD=1`), dirty-log incremental snapshot notes, fork-backed warm-pool design.

## 0.4.18 (2026-10-28)

Kubernetes on a Mac: the default pod network changes, and a command to reach pods from the Mac.

- Flannel is now the default pod network on macOS and with `--offline`; Cilium stays opt-in there (`--cni cilium`) and remains the default on Linux. On the Mac mini used for testing, a default (Cilium) cluster never became Ready while the same VM with flannel was Ready in about 160 s. The cause of the Cilium failure is not known, and the mini was also short of memory at the time.
- Flannel uses its `host-gw` backend: pod traffic is routed instead of wrapped in VXLAN, so the pod MTU is 1500 and there is less CPU work. Not run on a live cluster.
- `fluxctl kube route [--install|--remove]` prints, and with `--install` runs, the two `route` commands that let the Mac reach pod (10.42.0.0/16) and Service (10.43.0.0/16) addresses through the cluster VM. Unit-tested only.
- `fluxctl kube up` now says why the node is not Ready yet: every 30 seconds it names the Cilium pod, or k3s, that it is waiting for.
- Fixes to CI: formatting of the kube files, a test that assumed the default network, and the MCP script's tool lists. Docs: diagrams for the 0.4.17 features and the release pipeline.

## 0.4.17 (2026-10-28)

Kubernetes on a Mac, round 3: share to a phone, run amd64 images, expose Mac programs to the cluster, follow git branches, diff checkpoints, MCP tools, working-hours sleep. Linux packages now build for aarch64 as well (experimental).

- `fluxctl mcp serve` offers the cluster as MCP tools: `kube_status`, `kube_doctor`, `kube_checkpoints`, `kube_diff`, `kube_timeline`, and (with `--allow-write`) `kube_apply` (checkpoint, apply, report the diff), `kube_checkpoint`, `kube_restore` and `kube_undo`, so an AI agent's change to the cluster can be undone. Unit-tested only.
- `fluxctl kube trust --simulator`: trusts the local CA in the booted iOS/iPadOS simulators (`xcrun simctl keychain booted add-root-cert`), so HTTPS to `*.localhost` works there. Unit-tested only.
- `fluxctl kube doctor` checks whether Time Machine backs up, or Spotlight indexes, the VM folder, and `--fix` excludes it.
- `fluxctl kube supervise --active 09:00-19:00 --weekdays --eco`: sleeps the cluster outside working hours (and wakes it when they begin), and while the Mac is in Low Power Mode or throttling for heat. Unit-tested only.
- `fluxctl kube trim`: tells the host which blocks the cluster VM no longer uses (`fstrim`), so the disk file can shrink. It first reads the root device's discard limit and refuses with that reason when the VM's disk does not pass discards through. Unit-tested only; whether the VZ disk honors discards is not yet confirmed on a real cluster.
- `fluxctl kube diff [A] [B]` and `kube timeline`: every checkpoint now records an inventory of the cluster's workloads, services, config and namespaces (images, replicas, a spec hash; secret values are only hashed), so what changed between two checkpoints, or since one, is shown without starting anything. Unit-tested only; not yet run on a real cluster.
- `fluxctl kube git install`: the cluster follows your git branch. A `post-checkout` hook saves the cluster as a checkpoint for the branch you leave and restores the one for the branch you enter (a new branch starts from the current cluster). Unit-tested only; not yet run against a real repository and cluster.
- `fluxctl kube host NAME PORT`: makes a program on the Mac a Service in the cluster, so pods can call it by name (a model server, Postgres.app, a dev server). A relay on the VM's gateway address, limited to the VM's network, forwards to the Mac's loopback until Ctrl-C. Unit-tested only; not yet run on a real cluster.
- `fluxctl kube up --rosetta`: gives the cluster VM the Mac's Rosetta and registers it for x86-64 programs at every boot, so amd64 binaries in containers run instead of failing with `exec format error`. Unit-tested only; not yet run on a real cluster with an amd64-only image.
- `fluxctl kube share SERVICE`: opens a service to a phone or computer on the same Wi-Fi, with a QR code, a time limit and a private-network-only filter.
- `fluxctl kube prompt`: a one-line cluster status for the shell prompt (starship, zsh, bash, fish), read from a file `kube supervise` keeps current; `supervise` now checks the pods even with `--no-notify`.
- `integrations/raycast`: script commands for start, checkpoint, undo, sleep, wake, status, doctor and share (also usable from Alfred and Shortcuts).
- `fluxctl kube doctor --fix`: makes the safe repairs inside the VM (unused images, the VM's resolver, its clock) and checks again. `kube doctor` also checks that the kubeconfig exists and points at the forwarded API port.
- Fixed `fluxctl kube host`: its service name clashed with the cluster `--name` option and clap rejected the command in debug builds; the argument is now `SERVICE`.
- Linux packaging: the aarch64 cross build of the eBPF programs uses the target architecture's kernel headers, the static guest agent check no longer needs the `file` command, and a `release-linux` dispatch without a tag builds `0.0.0-dev` instead of failing.

## 0.4.16 (2026-10-27)

**Kubernetes on a Mac that feels like Linux, and time travel for the cluster.** `fluxctl kube` gains plain `kubectl` and `.localhost` names with
HTTPS, 17 one-line development services (`kube add`), a rolling time machine (`checkpoint`, `try`/`undo`, `bisect`, `golden`, `chaos`),
sleep and wake, `dev`/`sync`/`cp` for working on code in the cluster, `logs`, `ps`, `doctor`, `pin`, `start` projects (also from an address)
and a menu-bar view. Studio gains a Docker page, Kubernetes workloads, events, checkpoints and a VNC console. Existing VM, sandbox and
Linux-backend behaviour is unchanged. Everything under `fluxctl kube` was proved on a real k3s on a Mac mini; each entry says what was not run.

- **`fluxctl kube menubar`: the cluster in the Mac menu bar.** Prints the state in SwiftBar and xbar's plugin format (pod count or `⚠` in red, `zzz` asleep; failing pods, apps with their Mac ports, `.localhost` names, checkpoints, clickable Sleep/Wake/Doctor/Status); `--plugin` prints the one-line plugin script. Nothing can break out of a line (`|` and newlines in names are replaced). It needs SwiftBar or xbar; FluxVM ships no menu-bar app.
- **`fluxctl kube pin`: the images the cluster runs, as `name:tag@sha256:...`.** Read from the pods' `imageID`s; system pods left out unless `--all`; unpulled images skipped. Paste into a manifest and the same bytes run everywhere.
- **`kube start --file https://...`: a project from an address.** Fetches the project file and its listed manifests (https only, redirects to http refused, 1 MiB each, at most 30, each a `.yaml` file inside the project's directory) and, without `--yes`, prints what it would do and stops.
- **`fluxctl kube cp SRC DST`: copy files between the Mac and a pod.** Both directions as a tar stream through the VM (64 MiB cap); the destination is a directory; a missing source is reported before anything moves; copying between two pods is refused.
- **Five more `kube add` apps: `keycloak`, `seaweedfs`, `vault`, `jaeger`, `temporal`**, 17 in all (S3 storage is SeaweedFS because MinIO's public images are no longer pullable: both quay.io and Docker Hub answer 401), each with its usual ports on the Mac and a `.localhost` name. Dev defaults with throwaway credentials, as the others.
- **Docs: why there is no `kube fork`.** FluxVM refuses to fork a VM on the Mac's NAT (the copy's network card comes up disconnected after restoring a saved state), and cluster VMs use it. Said in "What this is not", with `kube golden` and `kube reset` as the way to a clean copy.
- **`fluxctl kube logs NAME`: every replica's logs in one stream.** `kubectl logs deploy/web` reads one pod; this reads all pods behind a Deployment, StatefulSet or DaemonSet (through its own selector) and every container, tags each line `[pod/NAME/container]` and colors the tag per pod on a terminal. `-f`, `--since`, `--tail`, `--container`, `--previous` and `--timestamps` work; every name, namespace and duration is validated before it reaches the remote command. Proved on a real k3s on the Mac mini with a 2-replica, 2-container Deployment: all four streams appeared, `--container` narrowed it, `-f` kept streaming, a missing workload gave a clear error, and `| head` stopped cleanly. Not run: workloads with more than 50 pods, a pod that restarts while `-f` is running.
- **Docs: the names section no longer says "HTTP only", and says what WebSocket and keep-alive do.** Proved on a real k3s with a pod that records the request it receives: a WebSocket upgrade through `http://ws.localhost` arrived with `Connection: Upgrade` and `Upgrade: websocket` untouched and the 101 response and the bytes after it came back; a plain request arrived with `connection: close` and a spoofed `X-Forwarded-Proto` removed. Not run: a real WebSocket framing exchange or a dev server's hot reload, and HTTPS upgrades.
- **Hardening after an independent code review of the `kube` modules.** Fixed: two `kube forward`s of port-80 Services could be told they shared one Mac port; `forward` no longer overwrites a Service you named `NAME-local` yourself; a POST with a binary body no longer hides the Host header from the names router (it got a false 404); a keep-alive connection can no longer send a later request to the first request's service (requests close after each response unless they are WebSocket upgrades), and a client's own `x-forwarded-proto` is dropped; `Init:` statuses, `Evicted` and similar now count as failing pods in `ps`, `doctor` and notifications; the local CA is limited to `localhost` names (name constraints) and to leaf certificates (pathlen 0), its `trust` command quotes its path, and two processes creating it at once cannot leave a mismatched key and certificate; `db-restore` refuses a truncated or wrong-tool file before dropping anything; the names router backs off when accept fails and caps open connections; the certificate cache is bounded; `osascript` no longer blocks the supervise loop; deployment, namespace and container names may be up to 63 characters. Proved on a real k3s: real Postgres, MySQL and MongoDB dumps pass the new check and truncated or swapped files are refused; two forwards got 8080 and 8081; an existing `other-local` Service was left alone; a binary POST reached the pod; the CA shows `pathlen:0` and `permitted DNS:localhost`, a leaf for `shop.localhost` verifies and one for `bank.example.com` fails. The live run also caught a wrong guess of mine: the first MongoDB archive check used the wrong magic bytes and refused every real Mongo backup; it now uses the bytes read from a real dump. Not run: `Init:` statuses on a real pod (unit-tested only), WebSocket upgrades through the router, and name-constraint enforcement in a browser (checked with `openssl verify` only).
- **`fluxctl kube start`: a project in one command.** `fluxvm-kube.yaml` lists the cluster's size, images to load, apps to add, manifests to apply and services to forward; `kube start` builds all of it from nothing in that order and, run again, changes nothing. The file is validated before any slow step. Proved on a real k3s: one `start` built the cluster, Redis, a web Deployment and Service from a folder and a forward in 4 min 26 s; a second `start` took 7 s with every object unchanged; an unknown app was refused before a cluster existed. Not run: the `images:` list, Traefik with several apps, workers.
- **`fluxctl kube ps`: one screen about the cluster**, like `docker ps`: its state (running, asleep, stopped, not created), whether the API answers, how many pods are fine and which are failing (a bad status, or three restarts), the apps and forwards on this Mac with their ports, the names that work, and the checkpoints with the age of the newest. Proved on a real k3s through all four states, with Redis, a forward, a crash-looping pod and a checkpoint. Not run: a cluster with workers, and HTTPS shown (unit-tested only). It prints a "waiting for ssh" line from an underlying helper while it gathers.
- **Docs: one map of everything `fluxctl kube` does.** A diagram of how a Mac reaches the cluster VM and a table of every command by what you want to do, at the top of the Kubernetes page, plus a row in the README and the docs index. The table was checked against `fluxctl kube --help`. No code changed.
- **`fluxctl kube forward SERVICE`: a port-forward that stays.** Gives an existing Service a port on 127.0.0.1 (and a `.localhost` name) through a small companion NodePort Service that `kube supervise` keeps open, so it survives pod restarts and needs no open terminal. `--list`, `--remove`, `--local`, `--service-port`; 80 becomes 8080 because a Mac will not listen below 1024. Proved on a real k3s: answered by port and by name, kept answering after its pod was deleted (new pod's hostname), idempotent node port, headless/missing/low-port requests refused, port closed in about ten seconds after `--remove`. Not run: UDP (TCP only), another namespace.
- **`kube db-backup APP [FILE]` and `kube db-restore APP FILE`** for postgres, mysql and mongodb: a database's contents as one private file on the Mac, so a cluster can be rebuilt without losing the data. Runs the database's own dump tool in the pod; never overwrites a file. Proved on a real k3s for all three (rows written, app and volume deleted and re-added empty, restore brought the rows back; Postgres restore twice left two rows, not four). Not run: large databases (the dump is held in memory), cross-version restores. Also: `kube sync` does not delete files removed locally; they stay in the pod.
- **`fluxctl kube sync web --dir . --to /app`: reload without rebuilding.** Copies a directory into a running pod now and on every change (a tar stream through the VM into `kubectl exec`), so an interpreted app reloads in about a second with no image build and no restart. `--then CMD` runs a command in the pod after each copy; `.git`, `node_modules` and friends are skipped, and no Mac `._` files are sent. Proved on a real k3s: edit visible in the pod about 1.2 s later, 0.2 to 0.4 s per copy, zero restarts, bad destinations and targets refused. Not run: a real Node or Python dev server, several replicas (only one pod gets the files).
- **Ingress hosts on `*.localhost` just work.** With `kube up --traefik`, any `*.localhost` name that is not a published service goes to Traefik with its Host header intact, over HTTP and (after `kube trust`) HTTPS, so an Ingress for `shop.localhost` opens in the browser with no port and no `/etc/hosts` edit. Proved on a real k3s: two Ingress hosts returned their pods over HTTP, one over HTTPS, an unmatched host got Traefik's 404, and a non-`.localhost` Host was not forwarded. Not run: a browser, cluster-terminated TLS. Found while testing: the first boot with Traefik took about 4.5 minutes, and once the guest stopped accepting SSH connections until its VM was restarted; I could not tell why.\n- **`kube add redpanda|qdrant|meilisearch|clickhouse`** (12 apps now). Proved on a real k3s, all four at once: a Kafka `ApiVersions` request to Redpanda on 9092 returned error code 0 with 42 API keys, and its admin API reported ready; Qdrant answered its health check and dashboard; Meilisearch reported available; ClickHouse answered `SELECT 40+2` with 42 over HTTP and `kube connect clickhouse` returned its version. Redpanda advertises `127.0.0.1:9092`, so it must stay on that Mac port. `kube connect` now also opens `clickhouse-client`. Not run: producing and consuming a Kafka message from the Mac, Qdrant or Meilisearch data operations, the ClickHouse native port from a Mac client. LocalStack is not offered (its image needs an account token) and MinIO still has no image that works here.
- **macOS notifications from `kube supervise` when a pod breaks.** Every 30 s it checks the pods and notifies once per problem (crash loop, out of memory, image pull failure) after two bad checks in a row; `--no-notify` turns it off and `agent install` passes it on. Proved on a real k3s: zero notifications when healthy, exactly one each for a crash-looping and an out-of-memory pod over 200 s of flapping, none for a healthy pod; written to a log through `FLUXVM_NOTIFY_LOG`. Not run: seeing the banner on a screen.
- **`fluxctl kube trust`: `https://<service>.localhost`.** Creates a local certificate authority and prints the one command that makes the Mac trust it (never run for you unless you pass `--install`). With a CA present, `kube supervise` also serves the names on port 443 with a certificate minted per `*.localhost` name. Proved on a real k3s using the CA with curl (not installed in the keychain): HTTPS by long and short name worked, curl without the CA refused (exit 60), an unknown name listed the known ones, a non-`.localhost` name was refused at the handshake, and the certificate chained correctly. A unit test caught a name check that allowed a leading hyphen. Not run: installing the trust into the real keychain, and a browser.
- **`kube dev` and `kube doctor` proved on a real k3s, and fixed.** `kube dev`: a pod served v1, v2 after a saved edit, survived a broken build, and served v3 after the fix. `kube doctor`: passes on a healthy cluster; named an out-of-memory pod and an unpullable image and exited 1. Fixes: doctor's hints pointed at a `kube shell` command that does not exist (now `fluxctl ssh CLUSTER`); a crash loop that was between attempts at the moment of the check was missed, so a pod with three or more restarts now gets a warning; `kube add --help` still listed MinIO and five apps.
- **`fluxctl kube dev --app-image app:dev --deployment web`.** Watches a directory; on every save it rebuilds the image (`docker build` by default, or `--build CMD`), copies it into the cluster and restarts the deployment, then waits for the rollout. A failed build is reported and the watch continues; `--once` does a single cycle. **Not run live:** written while the test Mac was unreachable; only its pure parts (names, build and restart commands, the change detector) have unit tests, and CI is its first compile.
- **`fluxctl kube doctor`.** Checks what goes wrong for a cluster on a Mac and prints the fix for each: free Mac disk, a full-tunnel VPN, the VM's disk, DNS and registry reachability from the VM, guest clock skew, and crash-looping, OOM-killed or image-pull-failing pods. A sleeping cluster is reported as asleep. Exits nonzero when a check fails. **Not built and not run yet:** written while the test Mac was unreachable, so neither its unit tests nor a live run have happened.
- **`fluxctl kube add postgres|redis|mysql|mongodb|rabbitmq|nats|mailpit|grafana`, `kube connect`, `kube open`, `kube apps`, `kube remove`.** A one-command local service with its usual port on 127.0.0.1, a connection string, a volume for its data and, for web UIs, a `http://<app>.localhost` name. A port already used on the Mac moves the app to the next free one and says so. `kube connect` opens `psql`, `redis-cli`, `mysql` or `mongosh` inside the pod; `kube open NAME` opens a service in the browser. A Service can ask for its own Mac port with the `fluxvm.dev/local-ports` annotation. Proved on a real k3s: Postgres answered the Postgres protocol through the forward; Redis answered PING and SET, and the key survived `remove` and `add`; Mailpit answered on its port and at `mailpit.localhost`; NATS and RabbitMQ answered HTTP on their port and by name; Grafana moved to 3001 because 3000 was taken and answered HTTP 200 on both; MySQL came up and answered the serving check; `kube connect redis` returned PONG. Only the port opening was checked for MongoDB, AMQP and NATS (no protocol exchange), and no real MySQL query was run. MinIO is not offered: its pod never became ready and prebuilt community images are no longer published.
- **Fixes found on the way:** the supervisor no longer treats ports its own forwarder holds as taken by someone else (which made it drop and reopen them, restarting the SSH forward each time); `add` waits until a port really answers instead of when it is merely open.
- **Kubernetes on a Mac that feels like Linux: plain `kubectl`, and names instead of ports.**
  - `kube up` now adds the cluster to `~/.kube/config` (backed up once; other entries kept; never switches your current context unless you had none). `kube use` makes it current, `down --purge` removes it, `--no-merge-kubeconfig` opts out.
  - While `kube supervise` runs, every published service answers at `http://<service>.<namespace>.localhost` on port 80 (`<service>.localhost` for `default`), including to a request that wakes a sleeping cluster. macOS refuses an unprivileged bind of `127.0.0.1:80`, so it listens on the wildcard address and drops connections from other machines. `--no-names` turns it off.
  - A hand-run `kube sleep` no longer sends a running supervise into a hang: it now leaves a marker while the VM stops. Before, supervise started `up` in that window and never reached the wake listener.
  - Proved on a real k3s: plain `kubectl get nodes` with no `KUBECONFIG`; `http://web.default.localhost/` and `http://web.localhost/` reached the pod; an unknown name listed the known ones; a request by name to a hand-slept cluster woke it and was answered in 3 s; `down --purge` removed the context and the file it had created. Not run: a mixed `~/.kube/config` with other people's clusters on a real machine (unit-tested only), and HTTPS.
- **`kube supervise` steps the guest clock whenever it brings the cluster back up**, so a restore made from the Studio (which cannot reach the guest) is followed by the same clock step the CLI's `restore` does. Measured on a real k3s with a restore sent through the daemon the way the Studio sends it: the kubectl port was reopened by supervise within about half a minute and the guest clock read 0 s skew at the first reading, 66 s after the restore began. That is inside the 20 to 80 s in which the guest corrects itself, so this run does not show how much of the correction was ours. The port reopening is the part proved.
- **Docs: the Kubernetes guide's time-travel features in one place, with diagrams.** A new "Time travel for your cluster" section (timeline, bisect, golden and matrix, chaos, sleep and wake) with five SVGs under `docs/assets/kube/`, a command and cost table, the guest-clock note, and the Studio Checkpoints tab. README and the docs index point to it.
- **A sleeping cluster wakes from the browser too.** While parked, `kube supervise` also holds the loopback ports of the services it had published, so opening `http://web.default.localhost:30080` wakes the cluster and is proxied through, as the first `kubectl` already does. Only services that were published when it went to sleep are held (a restarted supervise forgets them until the next wake).
- **Studio: a checkpoint timeline and an Undo banner on the Kubernetes Checkpoints tab.** Checkpoints appear as points on a line, oldest to newest, coloured by kind (automatic, before a try, asleep); clicking one asks to go back to it. After a `fluxctl kube try` a banner offers to undo it. Type-checked, and clicked through in a browser against a real daemon on the Mac mini: the timeline and banner render in light and dark, Undo brought back the cluster from before a `try` (the namespace it created was gone), and Sleep then Wake stopped and restored the machine. Not checked at phone width.
- **`kube supervise --sleep-on-battery` and `--sleep-on-lid-close`** (also on `kube agent install`). When the Mac runs on battery, or its lid is closed, and nothing has used the cluster for 2 minutes, supervise parks it; the next `kubectl` wakes it. The 2 minutes keep a `kubectl` that just woke it from being undone at once. Power state comes from `pmset -g batt` and `ioreg`. The parsers are unit-tested; the live path was **not** run, because the mini is a desktop on AC power with no lid.
- **`fluxctl kube chaos kill-pod|stop-k3s|fill-disk`.** Saves a checkpoint, causes the fault, waits `--hold` seconds, runs `--check COMMAND` (exit 0 means the app coped), then restores the checkpoint (`--no-restore` undoes the fault in place instead). `stop-k3s` and `fill-disk` are faults pod-level chaos tools cannot take back; a restore does. Exits non-zero if the check failed. Proved on a real k3s: `kill-pod` on a busybox deployment passed its check, `stop-k3s` failed its `kubectl get nodes` check as it should and the API came back, `fill-disk --no-restore` ran and cleaned up. Single-node clusters only.
- **`fluxctl kube golden`, `kube reset` and `kube matrix --runs N -- COMMAND`.** `golden` marks the cluster as it is as the known-good state; `reset` returns to it in about 8 s (the golden state is kept); `matrix` resets before every run, runs your command and reports which runs failed, exiting non-zero if any did, so a flaky test shows up as "7 of 10 runs passed; failed: 2, 5, 9". Proved on a real k3s: a namespace created after `golden` was gone after each reset, and 3 matrix runs of a test that only passes from a clean start all passed.
- **`fluxctl kube bisect -- COMMAND`: `git bisect` for cluster state.** It binary-searches the `auto-*` checkpoints, restoring each and running your test (exit 0 passes), and names the first failing one and the last good one. About 4 restores for 16 checkpoints. It saves the cluster first and puts it back at the end (`--stay` to keep the last tested state). Unit-tested (search steps, input checks); the error path was run on a real cluster, a full bisect over real checkpoints was not.
- **A restore no longer leaves the guest clock behind.** A restored guest woke about 342 s slow and fixed itself in 20 to 80 s; `kube restore`, `kube wake` and `kube undo` now step it at once. Measured on a real k3s: skew 0 s right after the restore.
- **Studio: Sleep and Wake buttons on the Checkpoints tab.** Sleep saves the `kube-sleep` checkpoint and stops the machine, the same parking `fluxctl kube sleep` does; Wake restores it. Type-checked, and clicked through in a browser against a real daemon on the Mac mini: Sleep saved the checkpoint and stopped the machine (about 18 s in the daemon), Wake restored it.
- **`fluxctl kube up` on a sleeping cluster wakes it** from the sleep checkpoint instead of cold-booting the VM. Proved on a real k3s: `up` on a sleeping cluster took 3 s and the node was Ready.
- **`fluxctl kube services` also prints a `friendly_url`**, `http://<service>.<namespace>.localhost:<port>`. `*.localhost` resolves to loopback, so
  services are told apart by name. Unit-tested only; not run against a live cluster.
- **`fluxctl kube supervise --idle-sleep 30m`, and the LaunchAgent takes the supervise flags.** The cluster parks itself after that long with no
  traffic through the API port or published services (measured from the SSH forwarder's byte counts; an open Studio page counts), and the next
  `kubectl` wakes it. `kube agent install` now accepts `--idle-sleep`, `--auto-checkpoint`, `--keep-auto` and `--no-auto-publish`. Proved on a
  real k3s: `--idle-sleep 60` slept after about 80 s and a `kubectl` woke it in 2 s. Off by default; single-node clusters only.
- **`fluxctl kube supervise --auto-checkpoint 1h --keep-auto 6`: a rolling time machine.** While the cluster runs, supervise saves an `auto-<time>`
  checkpoint on that interval and deletes the oldest beyond the newest N; stopped or sleeping clusters are skipped. Proved on a real k3s with a
  1 minute interval and `--keep-auto 2`: a checkpoint (1.1 to 1.8 s each) appeared every minute and the list stayed at two. Off by default.
- **`fluxctl kube try -- COMMAND` and `kube undo`.** `try` saves a checkpoint, runs your command (a `kubectl apply`, a helm upgrade) against the
  cluster and keeps the checkpoint; `undo` puts the cluster back as it was, running pods included, and forgets that checkpoint, so a second
  `undo` goes one step further back. On a real k3s: deleted a deployment through `try`, `undo` brought it back (save 1.5 s, undo 12.5 s).
  `--keep N` prunes older ones. Single-node clusters only.
- **Studio: a Checkpoints tab on the Kubernetes page.** Save a checkpoint, restore one (with a confirm), or delete one, for a single-node cluster;
  the same `kube-<label>` snapshots that `fluxctl kube checkpoint` makes, so each tool sees the other's. Automatic, "asleep" and "before a try"
  checkpoints are labelled. A cluster with workers explains why it has none. NodePort and LoadBalancer services get an "open" link to
  `127.0.0.1:<node port>` (needs `fluxctl kube supervise`). No new daemon routes: it uses the machine snapshot routes.
- **`fluxctl kube sleep` and `wake`.** Sleep saves the cluster and stops its VM; wake brings it back as it was. Under `kube supervise` the first
  `kubectl` call wakes a sleeping cluster by itself. Proved on a real k3s: sleep 6 s, first kubectl 3 s, pod still Running. Single-node only.
  No idle timer yet.
- **`fluxctl kube supervise` publishes NodePort and LoadBalancer services to 127.0.0.1 by itself.** Create a service, `curl 127.0.0.1:<nodePort>`
  works; delete it and the forward goes. Loopback only; ports below 1024, the API port and ports already in use on the Mac are skipped.
  `fluxctl kube services` lists them (JSON). `--no-auto-publish` turns it off. Proved on a real k3s: nginx NodePort answered 200 from the Mac
  with no flags and refused after the service was deleted.
- **`fluxctl kube checkpoint`, `restore`, `checkpoints`, `checkpoint-rm`: save a running cluster and put it back.** A checkpoint is a snapshot of
  the server VM with its memory, so `restore` brings back every object and running pod exactly as they were, then waits for the node and
  re-opens the API forward. On a real one-node cluster saving took 1.0 s and restoring 12.8 s. Single-node clusters only: a cluster with
  workers is refused with the reason. The daemon's snapshot calls are reused; `VmApi` gains `list_snapshots` and `delete_snapshot`.
- **Studio: start, stop and restart a Docker container.** The Docker page now has a button per container for what you do most, with a spinner
  while the engine works and a toast when it answers ("web restarted", or "web was already stopped" when there was nothing to do).
  `POST /v1/docker/containers/{id}/{start|stop|restart}` (admin) is the route; any other action or a malformed id is refused before it
  reaches the engine. Create, remove and pull stay with the docker CLI.
- **Studio: scale, restart, cordon and delete from the Kubernetes page.** Deployments and StatefulSets get **+** and **−** (0 to 100
  replicas), every workload gets **Restart** (a rollout restart), pods get **Delete** (with a confirmation) and nodes get **Cordon** or
  **Uncordon**, each with a spinner and a toast. Four new admin-only routes under `/v1/kube/{cluster}/`; the page's old "read-only" wording is gone.
- **`fluxctl docker` and `fluxctl kube`: a stalled first boot says why.** A VM that never reports an address now says its first boot may be
  stuck on cloud-init installing packages (no internet, or a slow link), points at `fluxctl serial NAME`, and says the command can be run again to
  pick the VM up. When the guest answers ssh but Docker or Kubernetes is not ready in time, the error now carries what cloud-init says
  in the guest (`cloud-init status` and the end of its output log, read with `sudo`), so the cause is in the message instead of in a console.
- **Fleet: a VM's screen in the browser, through central.** The Screen tab of a VM that is not a macOS guest now opens its graphical
  console (noVNC, QEMU VMs) from the fleet console, so a VM's screen is reachable the way its SSH port already is, with no node or VNC
  port exposed. `POST /fleet/vms/{node}/{id}/ws-ticket` (the usual authentication; owned VMs, keys that may make changes, members
  and up) returns a 30-second single-use ticket and `GET /fleet/ws/{ticket}` is the WebSocket it opens; central asks the node for a ticket of
  its own with the fleet token and relays the node's VNC socket. It is a tunnel for every limit that matters: `tunnels.enabled`,
  `max_per_tenant`, idle timeout, maximum lifetime, revoke checks, the **Tunnels** page and the activity log. The ticket, not a cookie
  or a token in a URL, is the credential for the socket. `VncScreen` (and `wsUrl`) moved into `@fluxvm/ui-core` so Studio and the fleet
  console share one component; the node's Display tab behaves as before.
- **Studio: a Docker page.** The engine `fluxctl docker up` runs, in Studio: its version, the containers (state, Docker's own status text,
  published ports, age; filter and a running or not-running switch), the images (tags, size, containers using them) and a container's log in
  the same colourful window as a pod's (filter, tail length, follow, wrap, copy, download). Read-only and admin only. With no engine VM, a
  stopped one or a socket that does not answer, the page says what to run. Daemon: `GET /v1/docker` and
  `GET /v1/docker/containers/{id}/logs?tail=N`, talking to `/tmp/fluxvm-run-<uid>/docker-engine.sock` (checked against a real Docker 26.1 engine:
  list, images and framed logs). The log window is the pod's, generalised (`LogsPane`).
- **Studio: CPU and memory, Workloads and Events for Kubernetes clusters.** The Kubernetes page shows each node's CPU and memory use
  as a bar and each pod's CPU and memory (from the cluster's metrics-server; clusters without one just have no numbers), a *Workloads* tab
  (Deployments, StatefulSets, DaemonSets with ready of wanted and images; Services with type, cluster IP, ports and NodePorts) and an
  *Events* tab (newest first, warnings-only switch, namespace and text filters). Daemon: `GET /v1/kube/{name}` gains `metrics` and
  per-row usage, and `GET /v1/kube/{name}/workloads` and `GET /v1/kube/{name}/events` are new, read-only like the rest.
- **Studio: a VNC console for QEMU machines.** The Display tab of a running QEMU machine opens its graphical console in the browser
  ([noVNC](https://github.com/novnc/noVNC) 1.7.0, MPL-2.0, attributed in `NOTICE`, loaded on first use): keys and clicks, Ctrl+Alt+Del,
  full screen, view-only, fit to window and text sent to the machine's clipboard. The daemon side is `POST /v1/vms/{id}/ws-ticket` with
  `{"kind":"vnc"}` (admin, single use, refused with the reason when the machine is not a running QEMU machine with a VNC socket) and the
  existing `GET /console/ws/{ticket}`, which bridges the WebSocket to the VM's `vnc.sock` (raw RFB in binary frames). No port is opened.
- **Studio: Connect and Display tabs on a machine.** *Connect* lists the ways in as commands to copy: `fluxctl ssh ID` (with `-l` for the
  cloud-init user), plain `ssh user@address`, `ssh -p PORT` for each published port 22, and `fluxctl fleet ssh NAME` for access through
  your fleet's central, with what each needs and the machine's published ports (web ports get an Open link); it opens nothing, and
  quotes every value it puts in a command. *Display* (for `vz` guests) shows the guest's screen and, when you take control, sends
  clicks, scrolling and keys, through the node's existing `screenshot` and `input` routes; it is the display component the fleet console
  already had, now shared (`VmDisplay` in `@fluxvm/ui-core`).

## 0.4.15 (2026-10-24)

**Docker and Kubernetes on a Mac, and a Kubernetes page in Studio.** `fluxctl docker` and `fluxctl kube` each run in managed Debian VMs
on Apple silicon, and Studio can show, read and open what runs in the cluster. Existing VM, sandbox and Linux-backend behaviour is
unchanged; the daemon gains new API routes and three direct TLS dependencies (`rustls`, `tokio-rustls`, `rustls-pemfile`, already in the
lock through `reqwest`).

- **`fluxctl docker`: a real Docker engine in a FluxVM VM.** The built-in Docker socket maps containers to microVMs and cannot
  `build`, run Compose, bind-mount Mac paths or create networks. `fluxctl docker up [--share HOST[:GUEST][:ro]]` creates (or
  starts) a Debian VM running `dockerd` and publishes its socket at `{run_dir}/docker-engine.sock`; `env`, `status`, `down [--purge]`
  and `supervise` complete it, and `docker agent install` runs the supervisor as a LaunchAgent. Shared folders appear in the guest at
  the same path, so `docker build`, `docker compose up --build --wait`, bind mounts, networks and health checks work unchanged.
  `--publish HOST[:GUEST]` forwards chosen Mac loopback ports to the guest, so a published container port is reachable from the Mac.
  See [docs/docker-engine.md](docs/docker-engine.md) and `scripts/docker-engine-live-test.sh`.
- **`fluxctl kube`: Kubernetes (k3s) in FluxVM VMs, on a Mac.** Built the way `fluxctl docker` is.
  `fluxctl kube up` creates (or starts) a Debian VM running k3s, forwards the API server to `127.0.0.1:6443` over a supervised SSH
  connection, and writes a kubeconfig (cluster, user and context named after the VM, mode 600) to `~/.kube/fluxvm-NAME.yaml`,
  leaving `~/.kube/config` alone. `env`, `status`, `down [--purge]` and `supervise` complete it, and `kube agent install` runs the
  supervisor as a LaunchAgent. Also: `--share` and `--publish` as for `docker`; `--workers N` adds agent VMs (`NAME-w1`…) on a
  private network shared with the server, so nodes and pods reach each other (VMs on the default NAT network cannot); `kube load
  IMAGE…` copies images built with `fluxctl docker` into every node; `kube fetch DIR` plus `up --offline DIR` install from a
  SHA-256-verified download with no internet on first boot. **Cilium is the default pod network** (`--cni cilium|flannel`, chart
  pinned, `--cilium-version`), installed through k3s's helm controller; `--offline` defaults to flannel, which is pinned to the
  private card when there are workers. The LaunchAgent, SSH-forward and pid-file code is shared with `fluxctl docker`. See
  [docs/kubernetes-on-mac.md](docs/kubernetes-on-mac.md) and `scripts/kube-live-test.sh`.
- **Studio: Kubernetes page, pod logs and shell.** *Platform → Kubernetes* lists each `fluxctl kube` cluster (the VMs labelled
  `fluxvm.kube`) with its nodes and pods, read-only, using the client certificate in `~/.kube/fluxvm-NAME.yaml` of the daemon's user
  and reaching the API through the loopback forward that file names, then the server VM's own address. `GET /v1/kube` and
  `GET /v1/kube/{name}` serve it. Each pod has **Logs** and **Shell**: `GET /v1/kube/{name}/pods/{ns}/{pod}/log` returns the tail as
  text, and `POST …/exec-ticket` (admin) plus `GET /console/kube/ws/{ticket}` bridge the cluster's `exec` over mutual TLS to the
  browser terminal (single-use 30 s ticket, names validated). Logs open in a Terminal.app-style window coloured by level, key, number,
  address, URL and HTTP verb and status, with a `-word` filter, tail size, previous instance, follow, wrap, copy and download. The
  Machines page groups a cluster's VMs as `kube NAME`.
- **Studio: a traffic graph for Kubernetes clusters.** `GET /v1/kube/{name}/flows` runs `hubble observe` in each Cilium agent over the
  cluster's `exec` API and folds the flows into workload-to-workload edges (protocol, port, flow and new-connection counts, drops).
  The Kubernetes page gets a **Traffic** tab: a left-to-right service map with line weight by flow count, red for drops, a details
  panel per workload, and filters for namespace, name or port and for system pods. Needs Cilium (the `fluxctl kube` default);
  flannel clusters are told so.

## 0.4.14 (2026-10-23)

- **Linux release build.** The Linux package job now builds the eBPF objects with clang 18 (the Ubuntu 22.04 container's clang 14 could not
  build `fluxvm_qemu_egress` or the service XDP objects), trusts the workspace for git, and runs on runners with Docker. The verifier
  complexity budget for `fluxvm_tc` is 650,000 instructions (65% of the limit; the VM-edge program uses 548,638).
- **Removed the previous consoles.** `/console/legacy` and `/console/app.js` are gone from the node daemon and from fleet central (and the
  embedded `console.html`/`fleet_console.html` and scripts). Studio, at `/console/`, has everything they had.
- **Studio: stacks and ports on the node Machines page.** A strip per `fluxvm.stack` with Start all / Stop all, and a Ports column
  (`8080→80`). These were the two things the legacy node console had that Studio lacked.
- **Studio: team members.** A tenant's Members page (add by work email, change a role, remove or leave) and a Members button per tenant for the
  operator. This was the last page of the previous fleet console without a Studio equivalent.

## 0.4.13 (2026-10-23)

- **FluxVM Studio: a web UI for the node daemon and for fleet central.** `fluxctl serve` serves a React app at
  `/console/` and `fluxvm-agent central` one at its own `/console/`, both embedded in the binary (no Node at runtime) and
  working behind any reverse-proxy prefix. Node: overview with live events, machines (create wizard; console, guest,
  network and egress policy, storage, protect, migration), sandboxes, agent sessions, networks (virtual networks, groups,
  policies, services, flows, inspect), images, volumes, branches, backups, host (with the Mac pool on a Mac) and GPU passthrough, access and
  an API explorer. Central: hosts (cordon, drain, scrub, lease), VMs, networks, volumes, warm pools, tunnels, enrollment,
  operations, the image catalog, tenants and keys, billing with invoices, activity and webhooks. A central VM's sheet has its live
  screen with Control (clicks, scrolling and keys, macOS guests), snapshots and clones, and a command runner. Dark by default with a light theme, ⌘K palette, reduced-motion support. New:
  `POST /v1/vms/{id}/ws-ticket` and `GET /console/ws/{ticket}` (single-use browser WebSocket tickets, since browsers cannot
  send `Authorization` on one). The old consoles stay at `/console/legacy` for one release. `/console` now redirects to
  `/console/`. Tests: `ui/e2e/run.sh` (page smoke test on a mock API) and `ui/e2e/flows.sh` (the fleet forms against a real
  central and a simulated Mac) and `ui/e2e/run.sh vmtools` (a VM's screen, snapshots, commands and the catalog); `scripts/e2e/agent-central-api.sh` now checks the Studio routes, and
  `scripts/e2e/agent-central-vms.sh` clones a stopped VM through central. See docs/ui.md.

- **Egress policy for user-mode (slirp) guests.** `fluxvm_qemu_egress` allowed only loopback, so a guest on QEMU
  user-mode networking could reach nothing (no guest agent download, no package mirror, no control plane) and no policy
  could change that: `network/policy` needs a host-visible interface. The program now reads a per-VM policy from pinned
  maps: `loopback` (the unchanged default), `allowlist` (`cidr` + optional `tcp|udp/port` rules), `audit` (allow
  everything, record what an allow-list would have dropped) and `open`. Refused or would-be-refused destinations are
  counted per `(address, port, protocol)`, so `POST /v1/vms/{id}/network/egress/suggest` can propose the rules that
  fix a denial. New: `GET/PUT/DELETE /v1/vms/{id}/network/egress`, `…/egress/observed`, `…/egress/suggest[?apply=true]`,
  `GET/PUT /v1/network/egress/defaults[?apply_running=true]`, `CreateVmRequest.egress`, `[sandbox.dataplane]
  qemu_egress_mode` / `qemu_egress_rules`, and `fluxctl network egress*`. A VM started before this build keeps the old
  program (no maps) and must be restarted to take a policy. IPv4 only; Cilium rewrites service addresses to the backend
  before the hook runs, so rules must name the backend. See docs/qemu-egress.md.


- **`exec`, `shell`, `sandbox run` and `fleet exec` keep argument boundaries.** Several words after `--` were joined with
  spaces, so `fluxctl exec ID -- sh -c 'a b'` ran `sh -c a b` and `{{.Names}}`-style arguments were lost. They now use
  the same rule as `agent exec`: one argument is a shell line as typed, several are quoted word by word.

- **macOS: the vz runner no longer gets silently terminated.** The windowless runner is now exempt from AppKit
  automatic/sudden termination and holds an activity assertion while the guest runs, and a SIGTERM/SIGINT it receives
  is logged (`{"event":"signal"}` in `vz-runner.log`) instead of looking like a clean exit. Previously a guest could
  vanish with no `vm.stop` event and nothing in the log.

## 0.4.12 (2026-10-17)

- **Docker Engine API shim.** On macOS, `fluxctl serve` listens on `{run_dir}/docker.sock` by default. Point Docker CLI
  at it with `DOCKER_HOST=unix://…/docker.sock` (`brew install docker`). Containers map to OCI sandboxes; images to the
  FluxVM OCI cache. Supported: `pull`, `images`, `run`, `ps`, `rm`, `logs`, `exec`, `stop`. Not supported: `build`,
  Compose daemon, bind mounts, Docker networks. See
  [docs/oci-sandboxes.md](docs/oci-sandboxes.md#docker-cli-docker_host). Live: `scripts/docker-compat-live-test.sh`.

- **Step-up TOTP for exec and writes.** `[[auth.mfa]]` pairs a static API token with a TOTP secret file; guest exec,
  shells and (optionally) every write then need a current code in `X-Fluxvm-Totp` (`fluxctl --totp`). Codes are
  single-use, repeated failures lock the token out, and the audit log records `mfa=`. See docs/host-hardening.md.
- **VMM Guard exec allow-list and signed rule packs.** `fluxvm-guard apply --exec-policy` restricts a guarded
  cgroup to approved executables; `--rule-pack` loads signed, time-limited deny rules (exec, open, device) as a
  virtual patch. `learn-exec`, `sign-exec-policy`, `sign-rule-pack` and `pack verify` are new. Signing is shared with
  the image catalog (`fluxvm_core::signing`). Verified on a BPF-LSM kernel with
  `scripts/test-vmm-guard-exec-patch-host.sh`.
- **Guard status over REST and `fluxctl guard`.** `GET /v1/vms/{id}/guard` (read-only) reports mode, exec
  allow-list, applied rule packs and `expired_packs`; `fluxctl guard ...` wraps `fluxvm-guard` locally.
- **Fix: guard device/file allow-lists never matched.** Device numbers were encoded in the userspace layout, but the
  kernel compares `(major << 20) | minor`, so the device, writable-file and new exec allow-list keys all missed.

## 0.4.11 (2026-10-16)

- **macOS package is Developer ID signed and notarized.** The published Homebrew / GitHub tarball is notarized and
  stapled. `fluxctl` is signed with `com.apple.security.cs.disable-library-validation` so Hardened Runtime can load
  Homebrew's `libhivex` (different Team ID). First clean cut after the 0.4.10 asset churn.

- **Speculate reports egress from the VM's network policy.** Sandbox speculate results include whether the sandbox
  could reach the network, derived from the applied policy (not a guess).

## 0.4.10 (2026-10-16)

- **QMP sockets under the short `run_dir` (macOS `sockaddr_un` overflow).** Putting `qmp.sock` under
  `~/Library/Application Support/FluxVM/instances/<uuid>/` (or `migration-receivers/…`) overflows the ~104-byte Unix
  socket path limit on macOS; launches and CI then failed with `path must be shorter than SUN_LEN`. QEMU now binds
  `run_dir/qmp/<id>.sock` (default `/tmp/fluxvm-run-<uid>/…`), records it as `control_socket`, and falls back to the
  legacy workspace path for older VMs. Migration receiver workspaces move to `run_dir/mr/<id>/`. Recovery tests use a
  short `/tmp` tempdir. Unit-tested: machine-type reconcile + expired receiver TTL (`fluxvm-scheduler` 300/300).

- **Linux release package is built in an `ubuntu:22.04` container.** The self-hosted runners differ in OS release, and a
  package linked on a newer glibc (2.38/2.39) failed the workflow's own 22.04 smoke test. The glibc floor is now 2.35
  whatever runner builds it, and the runner host needs no sudo. Smoke test and release attach run as a separate job.
- **`apple.host_gpu`: host Metal/MLX inference for offline VZ sandboxes.** Linux guests cannot use GPU passthrough; with
  `host_gpu: true` (sandbox create, session `runtime.host_gpu`, or `fluxctl agent run --host-gpu`) the daemon relays guest
  `http://127.0.0.1:8080/v1` over vsock to `[apple].host_infer_port` (default 8080), installs the cloud-init forwarder, and
  injects `OPENAI_BASE_URL` on exec. `GET /v1/host/infer` / `fluxctl infer status` probe the host server; `fluxctl infer serve
  --stand-in` is a stub for path tests. Docs: [host-inference.md](docs/host-inference.md). Unit-tested (wire + cloud-init);
  live path: `examples/agent-sandbox-demo/local-model.sh`.

## 0.4.9 (2026-10-16)

- **`fluxctl vm rename|clone|fork`: the VM verbs under one noun.** `rename-vm`, `clone-vm` and `fork-vm` read differently from
  `fleet`, `macos-pool` and `vm-template`. `vm <verb>` is the same command (it is rewritten to the existing handler, so there is
  one implementation and one set of flags). Nothing is removed or changed: the hyphenated names keep working, and on a terminal
  they print a one-line "now `fluxctl vm clone`" note on stderr (nothing on a pipe, so scripts and captured output are
  untouched). The grouped `--help` and the docs use the new spelling. Not done, deliberately: removing the old names, which
  would be the breaking change. Unit-tested (all three verbs, the flags of `fork`, the hint, an unknown verb).

- **`[sandbox.dataplane] require_edge = true` refuses a VM that cannot be enforced.** A VM with no host-visible interface
  (user NAT, `network.mode = none`) has no edge to attach the dataplane to, so it has always run with no network policy,
  rate limit or flow records, even with `required = true` (the default), which only warns since the last release. With
  `require_edge = true` such a create is refused before launch with a message naming the fix. It is a separate key, off by
  default, because `required` is on by default and turning it into a refusal would reject every `mode = none` VM on upgrade;
  the nftables mode and `vz` VMs are not affected. Unit-tested (the two switches, and `apply_sandbox_policy` refusing and not
  refusing). Run live on a Linux host (`required = true`, `network.mode = none` qemu VM): `require_edge = true` gave HTTP 400
  with the message, `false` gave 201 and a running VM. Not run: a real tap/bridge VM with it on, macOS.


- **A locked Mac now says why warm-pool restores fail.** On a locked screen (or with nobody logged in) every snapshot
  restore fails; sandboxes then silently cold-booted and `macos-pool checkout` returned a bare restore error. The session is
  now read in one shared place (`fluxvm-core::login_session`, also used by `doctor`): `GET /v1/sandboxes/density` gains
  `login_session` and `restore_blocked`; new `GET /v1/macos-pool/status` / `fluxctl macos-pool status` report whether a
  checkout can restore and the slot counts; a checkout that fails because of the session returns 503 with the fix and leaves
  the slot idle; the warm-restore and hibernate-wake warnings carry the reason. Additive only (older readers ignore the new
  fields). Run on this Mac while its screen was locked: `status` and the density report both showed `locked` with the hint.
  Unit-tested: the parser, the 503 mapping, an older report without the fields. Not run: a checkout of a real enrolled slot on
  a locked Mac (the 503 path), or an unlocked-to-locked transition.


- **The installer ends with `fluxctl doctor` and a one-line tab-completion command for your shell.** `fluxctl completions`
  already printed bash, zsh and fish scripts, but nothing told anyone. `scripts/install.sh` (and its copy served from the
  site) now lists `fluxctl doctor` first under "Next" and prints the exact completion line for `$SHELL` (creating the
  directory it writes into); `docs/install-macos.md` has the same in a short section. The Homebrew formula lives in the tap
  and is not changed here (a `generate_completions_from_executable` line would install them). Run: the message block for
  zsh, bash, fish and an unknown shell, `bash -n`; not run: a full install.

- **`scripts/preflight.sh` now runs `fluxctl doctor`, so the two cannot drift apart.** New `fluxctl doctor --host-only`
  checks the machine's prerequisites and skips the daemon check, for a host FluxVM is not installed on yet (an unopenable
  `/dev/kvm` is then a warning, since a packaged daemon runs as root). The script uses it when a `fluxctl` that has the flag
  is on PATH or built in `./target`, and otherwise runs its old checks, so it still works on a fresh machine. `--native-kvm`
  keeps its extra binaries. Run on macOS (wrapper path, fallback path, bad argument); the Linux run is listed in the PR.

- **`fluxctl doctor --fix` repairs MCP entries that `brew upgrade` left pointing at a removed path.** It rewrites only the
  entry's `command` to the current `fluxctl`, so `--allow-write`, `--context`, env and tokens survive (a plain `mcp install`
  rewrites the whole entry and drops them); an entry that does not name a `fluxctl` is left alone, a second run changes
  nothing, and the report is taken again afterwards. Without the flag `doctor` still never writes. The LaunchAgent is not
  touched (it starts a service): its fix command is still printed. Unit-tested (JSON and Codex TOML, comments kept) and run
  on macOS against a stale entry under a scratch `$HOME`. Not run: against a real upgraded Homebrew install.

- **`fluxctl doctor` no longer fails a healthy Linux host because of who runs it.** Run on a Linux host for the first time,
  as a user outside the `kvm` group, it exited 1 with `kvm FAIL` while the root daemon was healthy and its VMs were running.
  An unopenable `/dev/kvm` is now a warning while the daemon answers (it runs as another user), and stays a failure when
  nothing answers or `/dev/kvm` is missing. Also silenced two Linux-only dead-code warnings. Run on the Linux host as an
  unprivileged user (warn, exit 0), as root (ok, exit 0) and with no daemon (FAIL, exit 1).

- **macOS guests get their agent token from the host; nothing is provisioned by hand in a clone.** The guest agent
  needed a token typed into every macOS guest (no cloud-init), or it refused everything. The daemon now writes the VM's
  token to `agent-token` (0600) in the read-only `firstboot` share and attaches that share whenever a macOS guest has
  `apple.macos_vsock` and `agent.enabled`; `fluxvm-guest-agent --token-seed <file>` (set in the shipped LaunchDaemon plist)
  adopts it only while the agent has no token of its own, and a token already there always wins. Install the agent once,
  without a token, in the template. Unit-tested, and run live on an M4 with `scripts/vz-macos-agent-seed-live-test.sh`:
  macOS 26 installed from the cached IPSW, the agent installed with no token (it refused), a clone's guest token equalled the
  VM's, the agent log named the share, and `uname -sm` ran through the API; a clone with the agent off got no share. The
  share is readable by any process in the guest that can read it (like the other firstboot files). **Not run:** a macOS 27
  guest, FileVault, a token rotation followed by a reboot.

- **UDP published ports for container sandboxes.** `ports` accepts `HOST:CONTAINER/udp` next to TCP. The Mac's NAT
  relay is TCP-only, so a sandbox that publishes UDP gets the userspace gateway (`apple.usernet`) as its network card,
  which already forwards both; a UDP port is refused together with `expose`, `gateway_hosts` or private `networks`
  (not run with the gateway). Host-port conflicts are per protocol, and a sandbox's ports on the gateway now count when
  another sandbox asks for the same host port. Compose `ports: ["53:53/udp"]` imports as a UDP port instead of being
  refused. Unit-tested, and run live on an M4 with `scripts/oci-udp-ports-live-test.sh`: a UDP datagram and a TCP line
  to the published `127.0.0.1` ports are echoed by `nc` in an alpine container, a clash is refused, and delete frees
  the port. This is also the first live run of published TCP ports for container sandboxes. Not run: a UDP port next
  to volumes, restarts or health checks, and UDP through `--fleet` placement.


- **`fluxctl doctor` reports a locked or absent login session on a Mac.** Snapshot restore and warm-pool slots need a
  logged-in, unlocked session; on a locked or headless Mac they failed with no hint why. `doctor` now reads the
  console session from `ioreg` (`CGSSessionScreenIsLocked` inside `IOConsoleUsers`; `IOConsoleLocked` is not used,
  it said `No` while the session was locked) and warns with the unattended-hosts fix. Unit-tested on captured
  `ioreg` text, and run on an M4 whose screen was locked at the time (warned). **Not run:** a Mac with nobody
  logged in at the console, and the pool status endpoint does not report it yet.

- **A VM the dataplane cannot attach to is no longer skipped silently under `required = true`.** A VM on user NAT
  or `network.mode = none` has no host-visible interface, so the eBPF/Cilium dataplane has nothing to attach to and
  skips it (failing closed would be wrong: there is no edge). That skip was logged at `debug`, so an operator who set
  `[sandbox.dataplane] required = true` saw nothing while the VM ran without policy, rate limits or flow records. It
  is now a `warn` that says so; without `required` it stays at `debug`. Unit-tested (the decision is a pure function),
  and observed in a live daemon log on a Linux host: with `required = true` a `network.mode = none` VM logged the warning,
  and with `required = false` it logged nothing.



- **CLI rough edges.** `fluxctl --help` now lists `doctor` and prints the exit-code contract: `0` success, `1` an error
  or a failing `doctor` check, `2` a usage error, and for `run`, `sandbox run`, `ssh`, `fleet exec` and
  `agent exec` the command's own status (these pass the guest's code through, so they are deliberately not one
  enum). The `-o` help text and docs now name every command that honours it (`disk list`, `vm-template list` and
  `context list` were missing). `fluxctl mcp status` marks an entry `"stale": true` with a `fix` when its binary
  no longer exists, which is what `brew upgrade` leaves behind. `fluxctl run` and the SSH wait print a "still
  waiting" line every 15 s instead of staying silent for up to three minutes. Unit-tested; the progress lines
  were not run against a slow first boot.

- **`fluxctl doctor`: is this host ready?** A read-only report that works with the daemon down. It checks the daemon
  (`/healthz`, `/readyz`), the binaries on `PATH`, free disk under the state dir and, per platform, `/dev/kvm`
  (Linux) or the runner's `com.apple.security.virtualization` entitlement and memory headroom (macOS), plus MCP
  client and LaunchAgent entries that still point at a removed Homebrew `Cellar` path. Each warning or failure
  prints the command that fixes it; exit code 1 on a failure. Text by default, JSON with `-o json`. Unit-tested
  (the checks take injected observations) and run on an M4 with the daemon down (exit 1, fix printed) and up
  (exit 0). Run on a Linux host (192.0.2.10) as an unprivileged user, as root and with no daemon: see the next entry for what it
  found. **Not run:** the stale-path warning against a real upgraded Homebrew install (unit-tested only).

- **Fleet-level macOS pool checkout.** The per-Mac macOS pool (`/v1/macos-pool`, two slot-bound guests) could only be
  used by calling one Mac. Each Mac's heartbeat now carries its idle slot count (`apple.macos_pool_idle`, absent when
  the daemon would not say), and `fluxvm-agent central` has `POST /fleet/macos-pool/checkout` (operator): it checks a
  slot out on the healthy, uncordoned Mac with the most idle ones, tries the next when a report was stale (409), and
  names the node in the reply; `POST /fleet/macos-pool/{node}/{id}/return` gives it back. Operator-only for now (no
  tenant leasing). Unit-tested with stub nodes only; not run across real Macs.

- **`vz` capability table: what the macOS 27 SDK cannot do.** Added a row for virtio-input devices, a GDB debug stub,
  a guest battery and clipboard sharing for macOS guests: the SDK headers have no public API for them, so FluxVM cannot
  offer them. The one unwired public class is the custom-Virtio shared-memory region, which needs a guest-side driver
  to be useful and is left out for now.

- **Cross-Mac private networks: a real-cipher loopback test.** `fluxvm-vz-switch` had overlay tests only with a
  stand-in cipher. A new integration test runs three switches with the real AES-256-GCM overlay on one machine
  (flood across Macs, unicast after learning, a 1400-byte frame, and a wrongly keyed switch that neither receives nor
  injects). Still not run on two real Macs.

- **Rebalance plan for `vz` Macs (dry run).** `GET /fleet/rebalance/plan[?high_water=0.85&max_moves=10]` (operator)
  lists which VMs could leave a Mac whose memory use is above the high-water mark (of what VMs may use, after macOS
  headroom) and which Mac each would fit on without going over the mark or out of CPU. Only VMs created `reschedulable`
  or ephemeral are candidates and macOS guests never are, the same rules as a reschedule drain; there is no live
  migration, so applying a move is a recreate. Changes nothing. Unit-tested only; not run on a real fleet.

- **`vz` placement prefers a Mac that already has the image.** Each Mac's heartbeat now lists its cached built-in images
  (new `GET /v1/host/images`), and `fluxvm-agent central` adds a bonus for a host that holds the requested image name,
  so a new `debian-13` VM lands where the ~400 MB download is already done instead of fetching it again. A host that
  cannot fit the VM is never chosen for it. A path in `image` carries no bias. Unit-tested only; not run across two Macs.

- **`apple.usernet` live checks, and the rows that said "unverified" now say what ran.** New
  `scripts/vz-usernet-live-test.sh` boots a Debian 13 guest on an M4 and checks: root login with an SSH key written
  into the root disk offline (cloud-init copy dropped), a TCP forward, a UDP forward answered by a guest listener,
  guest traffic and a DNS lookup in `/v1/netobs/flows` and `/v1/netobs/dns`, and the runner's plain refusal of a pause
  on a paused VM. All passed. Not covered: the vsock-to-TCP relay and the `fluxvm-blockd` NBD client.

- **Volumes on `vz` VM sandboxes.** `volumes` were refused unless the template was QEMU-backed, although `vz` already
  mounts `shared_folders` as virtiofs. A Mac sandbox now takes named volumes (persistent host directories, cloud-init
  fstab mounts, cold boot). Verified on an M4 by `scripts/vz-sandbox-volume-live-test.sh` (write from the guest,
  survives delete, re-read by a second sandbox); `read_only` and several volumes are unit-tested only.

- **`vz` placement keeps macOS headroom.** A Mac's heartbeat advertised all of its unified memory minus allocated VMs,
  so `fluxvm-agent central` could fill a 16 GB Mac to the last MiB and leave macOS to swap. It now advertises memory
  after the larger of 3 GiB and a quarter, the rule Kairon's Mac node already uses (`apple_placement::allocatable_mib`).
  Unit-tested only; not run on a second Mac.

- **Docs and comments no longer call hardware-verified Apple features unverified.** `apple.usernet` (DHCP, DNS, TCP
  egress, TCP forwards, policy) and macOS-guest vsock were verified on an M4 (hardware log in `docs/macos.md`), but
  the capability table, model docs, runner header and one doc paragraph still said "unverified" or "never booted".
  They now say what ran; UDP forwards on usernet remain unit-tested only. No behaviour change.

- **Migration retries no longer inherit a cancelled attempt's limits.** `migration/start` stated capabilities but not
  the tunables, and QEMU keeps them: after a cancelled 1 Mbps attempt, a retry with default settings stayed `active`
  and never finished. Every start now sets `max-bandwidth`, `downtime-limit`, multifd channels and the auto-converge
  throttle, using QEMU's own default when the request leaves one out. Found by the two-host script; the retry now
  completes in about 4 s.

- **Linux aarch64 release package is cross-compiled.** The release workflow built it on a hosted arm64 runner this
  organization does not have, so the job queued forever. It now cross-compiles on x86_64 (marked experimental: a
  failure does not block the x86_64 package or the release), and `scripts/package-linux.sh` packages a cross-built
  binary. Workflow and script only; no aarch64 release has been cut with it yet.

- **User-manual PDFs removed.** `docs/user/pdf/` (four PDFs, their HTML sources and an index) and the README section
  listing them are gone; the markdown manual is the source. The PDF builder (`build-user-pdfs.mjs`), the
  `.docs-tools` markdown dependency and the PDF copying in `sync-to-website.mjs` are removed too.

- **AppArmor: Kairon image cache and shared-disk locks.** The `fluxctl`/`fluxvm` profiles allow read+lock on
  `/var/lib/kairon-node/image-cache/**` (files are `kairon`-owned 0600, so `owner` never matched; every image-booted
  Machine failed `opening base image ... Permission denied`) and `k` on `owner /**` for QEMU's image lock on a
  `storage=shared` disk. `scripts/test-apparmor-profile-rules.sh` checks both, in CI. Found on a two-node Kairon
  cluster: the veyron daily-ops E2E went from 18 to 37 passed. Reload with `apparmor_parser -r`.

- **QEMU live migration: machine type, relay, retries.** A receiver boots the source's concrete machine type
  (label `fluxvm.dev/machine-type`, refused when the host's QEMU lacks it). The TCP relay closes both sides when
  either ends and now fronts every QEMU source (the egress hook drops non-loopback dials). Capabilities/params are
  restated on each attempt, a leftover TLS creds object is replaced, cancelling a completed non-post-copy migration
  resumes the guest, and a receiver still receiving keeps its TTL. Unit-tested, and run live between two hosts (shared NFS disk, TCP relay) with
  `scripts/test-migration-two-host.sh`: pre-copy, multifd, post-copy, x509 TLS (no `tls_hostname` given), a cancel
  mid-transfer followed by a retry, an unsupported machine type refused, a source on QEMU 8.2.2 into 10.2.1, and a source on QEMU 7.2.22 (Debian 12, machine `pc-q35-7.2`) into 10.2.1.
  In each the guest kept its uptime across the move. Also run: zstd multifd compression, and auto-converge with a
  guest dirtying memory (QEMU throttled the guest CPU up to 99% and the migration converged). Not run: a source
  older than QEMU 7.2. The script's `rapi` no longer aborts when the daemon restarts mid-poll, and a source guest that
  never answers now prints the VM record and console tail.

- **Browser terminal: search, copy mode, quick select, prompt marks, command palette.** `⌘F` search, `⌃⇧X` vi-like copy
  mode, `⌃⇧Space` quick select (URLs, paths, UUIDs, IPv4, hashes, numbers on screen), `⌘↑`/`⌘↓` between prompts,
  `⌘⇧P` palette. Prompt marks are OSC 133 from the bash rc file, emitted only for `TERM_PROGRAM=FluxVM`. Node tests
  cover the matcher, hint labels, motions, yank, prompt jumps and palette filter; each was also driven in headless
  Chrome on a vz session. Quick select misses matches wrapped across rows; not run in Safari or Firefox.

- **Browser terminal.** `/console/terminal?session=<id>` and `fluxctl agent shell --web`: xterm.js (vendored, MIT) with
  WebGL, tabs and split panes, themes (default "Neon Storm" after the author's WezTerm config), inline images
  (sixel, iTerm2), links, a clock, and WezTerm-style keys. Auth for the WebSocket is a 30 s single-use in-memory ticket
  (`POST /v1/agents/sessions/{id}/pty-ticket`). Run in headless Chrome on vz.

- **Plain ssh into a session and terminal-program forwarding.** `fluxctl agent ssh-config <session> [--name N]`
  (`GET .../ssh`) prints an OpenSSH `Host` block (address, or a `vsock-proxy` ProxyCommand for an offline guest) so
  `ssh`, `scp`, `rsync` and WezTerm's `wezterm ssh` work; local machine only, refused to tenant tokens.
  `fluxctl agent shell` forwards `TERM_PROGRAM` and its version. Hyperlink, inline-image (iTerm2, sixel, kitty), mouse
  and 24-bit colour sequences were checked to arrive intact; no real WezTerm was available to draw them.

- **Terminal look.** `fluxctl agent shell` forwards the local `TERM` and truecolor `COLORTERM` to the guest and, for a
  bash login shell, adds colour for `grep`/`diff`/`ip`, `ll`/`la`, coloured man pages and compiler messages (`--plain`
  turns it off). Checked by variables and aliases in the guest, not by a Terminal.app screenshot.

## 0.4.8 (2026-10-13)

This release adds **AgentSession**, a single object an agent drives instead of assembling VM, sandbox, snapshot and
fork itself, with background jobs, a file API, git verbs, an interactive terminal, preview URLs (including
WebSockets), command rules, volumes, rollouts and trajectory/OTLP export, plus per-disk I/O throttling on QEMU.
Session behaviour below was run on an Apple M4 (`vz`, stock `debian-13`); the in-tree KVM fork, tenant tokens against
a real daemon, Linux, a real OpenTelemetry collector and a successful `git clone` were not run.

### Added

- **Terminal resize.** `fluxctl agent shell` forwards a local window resize (SIGWINCH) as a `{"resize":{...}}` text
  frame; the daemon sets the guest tty's size, so editors and `top` reflow. Run live: 30x100 to 50x160 to 20x70
  reported correctly in the guest and a `WINCH` trap fired.
- **Interactive terminal for agent sessions.** `fluxctl agent shell <session> [-- cmd]` (WebSocket
  `GET /v1/agents/sessions/{id}/pty`) gives a real pty over `ssh -tt`, on offline sessions too (vsock proxy). Exit
  codes propagate; open/close are ledgered (counts, not content). Size follows the local window (resize is forwarded); refused for
  sessions with command rules; `capabilities.pty` is now true on vz. Run live on vz with a local pseudo-terminal.
- **OTLP trace export.** `fluxctl agent export <session> --otlp http://collector:4318 [--otlp-header K=V]` sends a
  session's trajectory as one OTLP/HTTP JSON trace (root span plus a span per step). After-the-fact, built from the
  ledger: no live stream, no reasoning content. Checked against a stub receiver, not a real collector.
- **Preview URLs carry WebSockets.** A WebSocket upgrade on `/preview/{token}/...` is now bridged to the guest with
  the same token check (it used to answer `101` and then drop). Run live on vz with Chrome DevTools: navigate,
  evaluate, screenshot. Docs gain a Chromium/CDP recipe for the stock image (needs `socat` because Chrome binds
  DevTools to localhost). No browser image, no Playwright client run.
- **Volumes for vz agent sessions.** `runtime.volumes` / `fluxctl agent run --volume NAME:/path` attaches a named
  host volume as a virtio disk, formats it ext4 only when `blkid` says it is empty, mounts it and persists an fstab
  line. One VM at a time (`409` otherwise), no fork for such a session, tenant tokens refused. New sandbox create
  field `extra_disks` (vz). Run live on vz: data written in one session was read in the next.
- **Rollouts.** `fluxctl agent rollout <session> --count N -- <cmd>` (MCP `session_rollout`) forks N children, runs
  the command in each in parallel, returns every exit code and output, then deletes the children (`--keep` to keep
  them). It is composed client-side from fork, exec and delete, so it follows fork's rules (in-tree KVM, or a vz
  session with no NIC) and each child is a full sandbox. Run live on vz: 3 children, fork 2.5 s, parallel exec 129 ms
  wall; each child saw the parent's file. Not a reward/RL harness: no scoring, no reset-to-checkpoint verb.
- **Process rules enforced.** A session's `policy.process: {allow, deny}` (glob patterns over the command string) is
  now checked on `exec` and job start: a refused command is `403` and ledgered as `exec.refused`/`job.refused`.
  Compound commands are split and each piece checked. This is a guardrail against accidents, not a sandbox
  boundary. `process.ask` is refused at create (no approval flow yet); `filesystem` rules are still unenforced.
- **Trajectory export.** `GET /v1/agents/sessions/{id}/trajectory` merges the session ledger and the sandbox's VM
  events into one time-ordered, numbered list; `fluxctl agent export <session> [--out file]` writes it as JSON Lines
  (a header line, then one step per line). It records what the API and hypervisor layer did, not the agent's
  reasoning, which FluxVM never sees.  `--otlp` sends the same data as OpenTelemetry traces.
- **File API for agent sessions.** `GET .../files?path=` (list or stat), `GET|PUT .../files/content`, `DELETE .../files?path=&recursive=`; `fluxctl agent put|files|cat|pull|rm-file`; MCP `session_files`, `session_file_read`, `session_file_write`. About 1.5 MiB per write; deleting `/` or a one-component path is refused. Run on a `vz` NAT session on an M4.
- **Git verbs for agent sessions.** `GET .../git/status|diff|log`, `POST .../git/commit|branch`; `fluxctl agent git <session> status|diff|log|commit|branch`; MCP `session_git` (writes need `--allow-write`). Runs `git` in the guest, so the image needs it (stock `debian-13` has none: a session with network access can `apt-get install git`; an offline one cannot, and gets `409` with that message). A diff is capped at 256 KiB. No push, pull, fetch, merge, rebase or checkout of an existing branch.

- **Background jobs for agent sessions.** `fluxctl agent bg|logs [-f]|kill`, MCP `session_job_start|read|kill`, and
  `POST /v1/agents/sessions/{id}/jobs`, `GET|DELETE .../jobs/{job}`: a detached command whose output is read from a byte
  offset. Polling over exec, not a stream; no stdin or TTY. Run on a `vz` NAT session on an M4.

- **AgentSession API and CLI.** `POST/GET /v1/agents/sessions`, `GET|DELETE .../{id}`, `.../exec`, `.../checkpoint`,
  `.../restore`, `.../fork`, `GET .../events`, `GET .../artifacts`. `fluxctl agent run|ls|get|exec|checkpoint|restore|
  fork|timeline|artifacts|rm`. Sessions are tenant-scoped, survive a daemon restart, and keep an action ledger. Policy
  presets (`offline`, `developer-safe`, `open`) and host allow-lists are enforced; filesystem and process rules are
  recorded as `unenforced`. Fork works on `vz` for offline or allow-listed Linux guests and is refused with a reason
  (409) on NAT sessions. Timings and targets: `docs/benchmarks/agent-session.md`.
- **MCP tools** `session_*`, `sandbox_speculate`, `sandbox_changesets`, `sandbox_changeset_decide` (writes need
  `--allow-write`); **Go and Python SDK** session clients; `skills/fluxvm/SKILL.md`.
- **`scripts/install.sh`** (Homebrew-only; `--client`, `--no-service`, `--uninstall`, `--dry-run`); `/agents` page with
  install tabs and the microsandbox comparison (`docs/vs-microsandbox.md`).

- **Preview URLs for agent sessions.** `fluxctl agent expose|previews|unexpose`, MCP `session_preview`, and
  `POST/GET/DELETE /v1/agents/sessions/{id}/preview[s]` plus a token-gated `/preview/{token}/...` route: an expiring,
  revocable URL to one guest TCP port. Run on a `vz` NAT session on an M4; WebSocket, streaming and Linux not run.
- **Per-disk I/O throttling (QEMU).** `io.throttle` on data disks and `root_disk_io` sets IOPS and bandwidth limits
  (total or read/write, with optional bursts), applied by `block_set_io_throttle` when QEMU starts, on a migration
  target and on hot-add. `PUT /v1/vms/{id}/disks/{name}/throttle` and `fluxctl disk throttle` change them live and
  keep them for later starts; `GET /v1/vms/{id}/disks` reports them. vhost-user-blk disks are refused.
- **Host PSI.** `GET /v1/host/pressure` returns whole-host CPU, memory and IO pressure from `/proc/pressure`, in the
  same shape as `GET /v1/vms/{id}/pressure`. Kairon's DRS uses it to move Machines off hosts that are stalling.

### Fixed
- **The sandbox HTTP proxy now works on macOS.** It connected through the guest's Linux network namespace and failed
  on `vz` with "network namespaces are only available on Linux"; on non-Linux hosts it now connects to the guest's NAT
  address directly (`/v1/sandboxes/{id}/http/{port}/*`).

### Fixed
- **Cloud Hypervisor virtiofs shares.** The `--fs` argument (boot and hot-add) no longer passes `dax=off`. Cloud
  Hypervisor dropped DAX and current releases (v53 here) refuse the option, so a VM with a share exited at start while
  FluxVM reported it running.

## 0.4.7 (2026-10-13)

This release is about FluxMesh. It adds a new crate, `fluxvm-mesh`, and `fluxctl cloud`; **nothing in the macOS package
changes** except the version number, because the FluxMesh binaries are not packaged yet. Build them from source with
`cargo build -p fluxvm-mesh -p fluxctl`. Everything below is unit-tested only; none of it has run on real hosts.

### Added
- **FluxMesh core** (`fluxvm-mesh`, phases 1-3): a personal-cloud overlay control plane that sits above Network
  Fabric and Service Fabric without replacing either. Deterministic overlay IPAM, node/peer identity, NAT
  classification from multi-observer mappings, direct-before-relay path ranking, a cross-node service catalog,
  authoritative FluxDNS (`*.flux`, A and SRV), fail-closed ACLs compiled to Network Fabric CNP, exit-node and
  subnet-router policy, an authenticated relay (plain and native TLS on :443), a STUN client, and a Linux
  WireGuard reconciler (`fluxmesh-agent`). Binaries: `fluxmesh`, `fluxmesh-relay`, `fluxmesh-agent`. Docs in
  `docs/fluxmesh*.md`. State lives in `/var/lib/fluxvm/mesh` on Linux and
  `~/Library/Application Support/FluxVM/mesh` on macOS (`FLUXMESH_DIR` to move it). Not packaged in the macOS
  release yet, and the WireGuard/DNS/relay paths have only unit-test coverage; no multi-host run has been done.
- **FluxMesh enrollment and operator UX** (phase 4): zero-touch enrollment over verified TLS with short-lived,
  replay-protected HMAC invitations (the joiner generates its WireGuard key locally and sends only the public key),
  coordinated distributed key rotation with ack-before-activate and rollback, a dual-stack ULA overlay, rendezvous-hash
  FluxDNS HA, relay HA with multi-home failover and hysteresis, the `fluxctl cloud` flow (`up`, `status`, `invite`,
  `accept`, `serve-enrollment`), and the macOS NetworkExtension contract in `native/fluxmesh-macos` (not built or
  signed here). `fluxctl cloud` uses its own `--state` paths and does not use `--server`/`--server-token`.
- **FluxMesh public edge** (phases 5-7): an optional HTTPS ingress (rustls, HTTP/2, direct HTTP/3 on QUIC) with
  route-bound short-lived share links, native ACME v2 (HTTP-01 and DNS-01 including wildcards, with optional
  DNSSEC-AD verification), dynamic DNS (Cloudflare and a webhook), PCP/NAT-PMP/UPnP router mapping, overlay mDNS
  reflection, and a blind public relay for CGNAT sites (QUIC first, TLS/TCP fallback, active-standby or
  active-active) that never sees application plaintext or a site's certificate key. Adds Prometheus-style edge
  metrics, SLO diagnostics and OTLP span export. Binaries: `fluxmesh-{ingress,edge,mdns,pd,public-relay,metrics}`.
  Pulls `h3`/`h3-quinn` into the workspace. Not in the macOS package, and none of it has run against a real
  browser, CA, resolver or router yet.

### Fixed
- `fluxctl cloud serve-enrollment` declared `--tls-key` twice, so clap's debug assertion failed and the CLI test
  `every_subcommand_has_consistent_arguments` was red on `main`. It now uses the shared `--tls-key` option
  (`FLUXMESH_TLS_KEY`, default `<mesh dir>/tls/key.pem`).

### Docs
- `docs/fluxmesh.md` is now the overview for the whole FluxMesh stack (status, programs, files, ports, quick start);
  phase docs use `<mesh dir>` instead of hard-coded Linux paths. Network Fabric, cross-Mac networks, proof and
  status, the docs index and the README point at FluxMesh with its real status (unit-tested, not run on real hosts).
- Fleet operations and quickstart docs describe the generated operator token and `--no-auth`; the README's
  "What's new" and status table reflect 0.4.6 and the redesigned console.

### Repository
- `packaging/homebrew/fluxvm.rb` follows the published 0.4.6 package, and `examples/fleet-console-video/` holds the
  generator for the console demo video.

## 0.4.6 (2026-10-13)

The security-review round for the fleet platform: console tunnels end with their person and have a maximum lifetime;
viewers no longer get live screens or console logs (and the log view is drawn as a macOS Terminal window); the payment
gate covers start, restart, resume and snapshot restore; `/auth/login` is rate limited; shared warm pools are off for
tenants unless the operator allows them; and sign-up confirms the email address by a mailed link (a mail webhook is
needed before sign-up can be opened); the console has a new look (a top bar with grouped menus and the Zyvor Z);
and `fluxvm-agent central` makes and keeps an operator token when none is given. Three defaults changed: see "Behaviour
change" below.

Tested before release: `fluxvm-agent` (236) and `fluxctl` (187), the only crates that changed since 0.4.5; a package
built locally and installed through Homebrew from a throwaway tap (`brew test`, the `service install` guard,
`/healthz` and `/readyz`, the MCP handshake with a sandbox create, exec and fork, both demo scripts); the packaged
`fluxctl` against a source-built central for the sign-up confirmation flow; and the docs site build.

### Changed: `central` makes an operator token when none is given
- Starting `fluxvm-agent central` without `--token` used to leave `/fleet/*` open to anyone. It now generates a random
  operator token (`fvo_…`) on first start, stores it in `<state-dir>/operator-token` (mode 0600), prints it once, and
  reuses it on later starts. `--token` always wins; deleting the file gets a new one. **Behaviour change:** scripts that
  started central with no token must now send the printed one, or pass `--no-auth` (or `FLUXVM_AGENT_NO_AUTH=1`) to
  keep the open lab behaviour. `--ha-redis` still needs an explicit `--token` shared by every central, and
  `--oidc-issuer` refuses `--no-auth`.

### Changed: the fleet console has a new look
- **Netra-style shell.** A 48 px frosted top bar replaces the sidebar: the orange Zyvor Z with "FluxVM", grouped menus
  (**Overview**, **Cloud**: Macs, Networks, Images; **Compute**: Virtual machines, Volumes, Warm pools, Tunnels;
  **Billing**: Billing, Usage; **Access**: Members, API keys, Activity, Notifications, and for operators Tenants and
  Policy), search and ⌘K, alerts, refresh, a theme icon and an account menu. Menus open on hover or click, close with
  Esc or an outside click, and move with the arrow keys. Below 860 px the groups sit behind a menu button.
- Netra's colours, hairline cards, pill buttons and focus ring in light and dark; icons are inline SVG (no icon font);
  the favicon is the Z. Routes (`#/vms/<mac>/<id>`), roles, SSO and the content security policy are unchanged.

### Added: sign-up confirms the email address; shared warm pools are opt-in
- **Sign-up email confirmation (policy `signup_require_email_verification`, on by default).** `POST /signup` records a
  pending sign-up (24 hours) and mails a link through the operator's **mail webhook** (`--signup-mail-webhook URL|log`,
  `--signup-mail-secret-file`, needs `--public-url`; central does not speak SMTP). The answer is `202`, the same whether
  or not the address has an account. The link opens a page whose button (`POST /signup/verify`, also JSON, also
  `fluxctl fleet signup-verify`) creates the tenant with `owner_email_verified` and shows its token once, so a mail
  scanner cannot use a link up. The Stripe customer is made then. A confirmed owner's first SSO sign-in no longer
  rotates the token. Sign-up cannot be opened while confirmation is required and no mail webhook is set.
  `GET /signup/config` reports `email_confirmation`; the console's sign-up sheet says "check your email".
  **Behaviour change:** a central that had `signup_enabled` and no mail webhook now keeps sign-up closed until one is set
  (or confirmation is turned off, for labs).
- **Shared warm pools are off for tenants (policy `allow_shared_pool_claims`, default `false`).** Their VMs share a
  network and the image's credentials between tenants, and a tenant could plant something in a warm VM that another
  claims next; neither network isolation nor per-claim secrets fixes that. Tenants use pools of their own; the operator
  can allow shared claims for tenants that trust each other. **Behaviour change** for operators using shared pools.

### Changed: viewers no longer get live screens or console logs; console log viewer redrawn
- `GET /fleet/vms/{node}/{id}/screen` and `/logs` now answer `403` for the `viewer` role (both can hold secrets);
  members, admins, owners, API keys and the operator are unchanged. The console says why instead of showing a broken
  picture.
- The console's log view is drawn like a macOS Terminal window: traffic lights, a title, line numbers, a blinking
  cursor, times compacted to `HH:MM:SS.mmm` (full value on hover), sources and keywords in colour, and ANSI colour
  codes honoured. All log text goes through text nodes.

### Fixed: payment gate and sign-in flooding
- Start, restart, resume and snapshot restore are held for a tenant that still owes a payment method, like create and
  clone already were.
- `GET /auth/login` is limited to 20 sign-in starts per client address per minute (behind a proxy on the same machine,
  the forwarded address), so one caller can no longer evict everyone's pending sign-ins.

### Fixed: console tunnels outlived their person and had no end
- A tunnel opened from a console session is now ended (within 30 seconds) when that person is removed from the tenant or
  demoted to a viewer; before, only the tenant being disabled, the API key or the VM ending closed it.
- New policy field `tunnels.max_lifetime_minutes` (default 480, 1 to 10080): a tunnel closes that long after it opened,
  however busy; before, steady traffic kept one open for ever. Policies saved earlier load with the default. Signing out
  of the console and rotating the primary token still do not end open tunnels (documented).

## 0.4.5 (2026-10-12)

The first release after 0.4.4 that fixes what installing 0.4.4 from the Homebrew tap on a clean Mac turned up, and adds
the guard and flags for running a second daemon. Tested before release: the whole workspace per crate (2151 tests, none
failing; the two Linux-only crates do not build on macOS), a package built locally and installed through Homebrew from a
throwaway tap (`brew test`, the service, `/readyz`, the MCP handshake and a sandbox round trip, a second daemon beside
Homebrew's, both demo scripts), and the docs site build.

### Docs and site: agent sandboxes and the Mac cloud platform, with their evidence labels
- New `/agents` page on the docs site: the fork-into-four demo with its real output, the offline and local-model story,
  the measured memory table and the MCP setup, with the caveats (only offline sandboxes fork; copies keep the parent's
  identity; first create on a fresh daemon took 61 s).
- `/mac-cloud` now shows what a team gets (leases and tenants, snapshots, volumes, tunnels, warm pools, metrics, SSO,
  billing, SDKs), each card tagged with what it was run against; its steps use `fluxctl fleet`. `/mac` fixes the stale
  Homebrew tab (`brew install zyvorai/tap/fluxvm`) and drops the removed capacity estimates for the measured figures.
  The home page replaces its illustrative terminal and numbers with measured ones.
- README, POSITIONING and PRODUCT_OVERVIEW gain the agent-sandbox and platform rows; a PR-time `Docs site check`
  workflow builds the site before merge.

### Fixed: `fluxctl service install` no longer starts a second daemon beside Homebrew's
- It refuses, before writing the plist, when it runs from a Homebrew install, when a `brew services` plist for `fluxvm`
  exists, or when something already accepts connections on the configured `listen` address, and says what to do
  (`brew services start zyvorai/tap/fluxvm`, or a separate `listen` and `state_dir`). Both agents defaulted to
  `127.0.0.1:7788` and the same state directory, so the second one exited with `Address already in use` after it had
  opened the state directory. `--force` overrides; a reinstall over its own loaded agent is not treated as a clash.
- New global `--listen HOST:PORT` and `--state-dir DIR` flags (and `FLUXVM_LISTEN`, `FLUXVM_STATE_DIR`) override `listen`
  and `state_dir` from the config, before or after the subcommand; `service install` writes them into the LaunchAgent, so
  a second daemon is `fluxctl service install --listen 127.0.0.1:7789 --state-dir ~/fluxvm-second`. The guard checks the
  overridden address.

### Fixed: three rough edges found installing 0.4.4 from the Homebrew tap on a clean Mac
- `fluxctl mcp install` (and `fluxctl service install`, and the ssh ProxyCommand of `fluxctl fleet ssh`) wrote the versioned
  Cellar path (`/opt/homebrew/Cellar/fluxvm/0.4.4/bin/fluxctl`), which `brew upgrade` plus `brew cleanup` removes. They now
  write the version-free `opt` path when there is one.
- `GET /readyz` answered `503` on every Mac because it required the Linux eBPF dataplane. The dataplane is only required on
  Linux now.
- Stopping a VM on a Mac no longer logs `nftables table delete ... running nft (install nftables)`.

### Docs: install on a Mac with Homebrew
- New `docs/install-macos.md`: install, the service, a first VM, and wiring an MCP client, each tested from the published
  tap on an M4 from a fresh `HOME`. `fluxctl service install`, a real `brew upgrade` (0.4.1 to 0.4.4) and `brew
  uninstall` were run too; the page records the clash with `brew services` and that an MCP entry written by 0.4.4 or
  earlier is dead after an upgrade.

### Added: an agent-sandbox demo with real timings
- `examples/agent-sandbox-demo/local-model.sh`: a sandbox with no network card reaching a model server on the Mac's
  loopback through one vsock port. The relay was "unverified on hardware"; it is now verified on an M4 with a stand-in
  server and with a real `llama-server` model (SmolLM2-135M, a deliberately tiny model); not yet with MLX or a larger
  model.
- `examples/agent-sandbox-demo/run.sh`: an offline sandbox, a failing test, a fork into four running copies, four fixes
  tried in parallel, the passing one kept. About 4 s to fork and 0.3 s to test on an M4 mini; its README lists what it
  does not do (a NAT sandbox cannot fork; copies keep the parent's identity; the first create on a fresh daemon took 61 s).

## 0.4.4 (2026-10-12)

This is the first release since 0.4.1 with a package: the 0.4.2 and 0.4.3 tags were never published, because their macOS
package builds failed on the hosted runner (the USB helper could not import `AccessoryAccess`). Everything in 0.4.2 and
0.4.3 below ships here, together with the fleet platform and the fix.

### Fixed: the macOS package builds on hosted runners
- `scripts/package-macos.sh` leaves out `FluxVMUSBAccess.app` and its launch agent when the SDK has no `AccessoryAccess`
  framework (or with `FLUXVM_SKIP_USBD=1`) and says so; the release workflow summary notes it. USB passthrough then
  needs a source build (`docs/macos-signing.md`). Packages built where the framework exists are unchanged.


### Docs: Mac cloud operations guide, `fluxctl fleet` reference, node API and OpenAPI coverage
- New `docs/mac-cloud-operations.md`: every `fluxvm-agent central` flag, what central keeps on disk, which paths are
  public and why, a pre-launch checklist, and upgrade notes. New `docs/fluxctl-fleet.md`: all 65 `fluxctl fleet` commands,
  generated from the binary's `--help`.
- `docs/api.md`: node stats (`GET /v1/stats`), volumes (`/v1/volumes`) and tunnels (`GET /v1/vms/{id}/tunnel`), including
  which addresses a vz tunnel may reach.
- `schemas/fleet-openapi.yaml`: tunnels, metrics (`/fleet/metrics/*`, `/metrics`), pool status, members, sign-up,
  Stripe webhook, invoices and payment method, and the console sign-in routes (75 paths, 98 operations).
- Tenancy, warm-pool and billing docs now say what is not covered: viewers see screens and logs, tunnels outlive a
  sign-out, shared warm pools share credentials and a network, the sign-up email is not verified.
- `docs/fleet-quickstart.md`: the tenant commands that were run against the simulator for snapshots, volumes, power,
  logs, pools and tunnels.

### Added: vGPU (mediated devices) and GPU health
- `GET /v1/host/mdev` lists mdev parents, profiles (free instances, framebuffer size, MIG slices from MIG-backed
  profile names) and instances, with whether a VM lists or holds each. `POST /v1/host/mdev` creates an instance,
  idempotent for the same UUID, parent and type; `DELETE /v1/host/mdev/{uuid}` removes one a VM does not use. Both
  admin.
- `vfio_devices` takes mdev UUIDs next to PCI addresses; QEMU gets `vfio-pci,sysfsdev=/sys/bus/mdev/devices/<uuid>`.
  Entries that are neither, or listed twice, are refused at create.
- `GET /v1/host/gpus/health` judges each GPU from AER counters, PCIe link width and `nvidia-smi` (ECC, retired pages,
  temperature, MIG mode) when installed. `GET /v1/capabilities` reports `host.mdev` and `host.gpu_health`.
- Fixed: a VM with `vfio_devices` failed to start on the eBPF dataplane with `Could not open '/dev/vfio/vfio':
  Operation not permitted`; the VFIO container is now on its device-cgroup allowlist.
- Lab-tested from Kairon (`scripts/lab-vgpu.sh`, kernel 7.0, QEMU 10.2) with the kernel's `mbochs` sample driver:
  a VM booted with an instance by UUID, the guest saw it, and the instance was removed after stop. NVIDIA vGPU and
  MIG are unit-tested only. See `docs/vgpu.md`.



### Added: node API for volumes, tunnels, usage stats and restore (used by the fleet platform)
- `fluxvm-api`: persistent volumes (`/v1/volumes`), a TCP tunnel to a VM's port (`GET /v1/vms/{id}/tunnel?port=N`,
  WebSocket, admin only), and the vz usage and storage reports central graphs.
- Tunnels to a vz guest connect only to an address on this Mac's vmnet `bridge*` interfaces (the address is what the
  guest printed on its own serial console), never to the Mac's LAN or to an address another VM on the node reports.
  Namespace guests may use `169.254.x.y` (never the metadata address), which tunnels refused before.
- `fluxvm-scheduler`/`fluxvm-apple`: node stats, restore-from-snapshot and the runner/usage plumbing for the above.

### Added: fleet SDKs, an OpenAPI description and a Terraform provider
- `schemas/fleet-openapi.yaml`: OpenAPI 3.1 for central's fleet API (tenants, keys, leases, VMs, networks, images,
  webhooks, prices, billing, budgets, usage, events, policy), plus the volumes and pools shapes.
- Go: `github.com/zyvorai/fluxvm/go/fleet`, a typed client with context support, bearer auth, an `APIError` with
  status and central's message (`errors.Is` with `ErrNotFound`, `ErrConflict`, `ErrQuota`, ...) and retries of
  idempotent calls on 429/5xx (POSTs are never retried); `go/fleet/fleettest` is a stateful fake central for tests.
- Python `fluxvm.FleetClient` and TypeScript `FleetClient` with the same calls and retry rules (`Conflict` and
  `ServiceUnavailable` errors added).
- `terraform-provider-fluxvm`: resources `fluxvm_tenant`, `fluxvm_api_key`, `fluxvm_lease`, `fluxvm_vm`,
  `fluxvm_network`, `fluxvm_webhook`, `fluxvm_volume`, `fluxvm_pool`; data sources `fluxvm_images`, `fluxvm_nodes`,
  `fluxvm_tenant`; import by id or name. Tested over the plugin protocol against the fake central. `fluxvm_volume`
  and `fluxvm_pool` need a central with volumes and pools. See `docs/fleet-sdk.md`.


### Security: review fixes in the cloud platform round
- A sign-up owner's first SSO sign-in now rotates the tenant's primary token and clears its named keys and webhooks.
  Sign-up does not verify the email, so whoever held the sign-up token may not be that person.
- Stripe invoices are created with `auto_advance=false` and set to true when finalized, so a crash between the draft
  and its items cannot leave Stripe to finalize and charge a half-filled invoice.
- The default sign-up quota caps volumes at 100 GiB.
- Tunnels to a vz guest connect only to an address on this Mac's vmnet bridges (the address comes from the guest's own
  serial console), and never to an address another VM on the node reports. Namespace guests may use `169.254.x.y`
  (not the metadata address), which tunnels refused before.

### Added: usage graphs per VM and per Mac, `fluxctl fleet top`, and a Prometheus endpoint (fleet)
- Nodes serve `GET /v1/stats`: host CPU ticks, memory, free disk and VM counts, and per VM CPU seconds, memory and
  disk bytes (plus network bytes where the host can see them). `vz` guests are measured with `proc_pid_rusage` on the
  runner and the Virtualization XPC service that runs the guest; Linux backends from their cgroup and TAP device.
  `vz` guests have no network numbers (Virtualization.framework exposes none); every sample says where its numbers
  come from.
- Central samples every healthy Mac every 15 s (`--metrics-interval-secs`; 16 at a time, 5 s timeout, leader only)
  and keeps one-minute points for 24 hours in memory, bounded to 1000 VM and 500 Mac series; deleted VMs lose their
  series at once.
- `GET /fleet/metrics/vms/{node}/{id}`, `/fleet/metrics/nodes/{name}` (`?range=1h|6h|24h`), `/fleet/metrics/vms`,
  `/fleet/metrics/summary` and `POST /fleet/metrics/collect`. Tenants see only their own VMs and the Macs they lease.
- `GET /metrics` in the Prometheus text format: fleet, node, VM and tenant gauges and counters, leases, the HA leader,
  webhook deliveries and requests by route and status. It takes the fleet token or a scrape-only `--metrics-token`.
- Console: CPU, memory, disk and network charts with a 1h/6h/24h toggle and hover/keyboard tooltips in the VM details;
  CPU, memory and VM count in the Mac details; fleet CPU and memory tiles on the overview. Plain SVG, no library.
- `fluxctl fleet top [--sort cpu|mem]` and `fluxctl fleet metrics <vm> [--range]`. The simulated Mac reports varying
  usage. See `docs/fleet-metrics.md`.

### Added: VM snapshots and clones through the fleet
- `GET/POST /fleet/vms/{node}/{id}/snapshots`, `DELETE …/snapshots/{name}`, `POST …/snapshots/{name}/restore` and
  `POST /fleet/vms/{node}/{id}/clone`. A snapshot is an APFS clone of the disk and firmware files, plus with
  `include_memory` the guest's saved state (Virtualization.framework `saveMachineStateTo`); restore stops the VM, puts
  the snapshot back and starts it; a clone is a new VM on the same Mac from a snapshot or a stopped VM's disk, owned by
  the source's tenant and counted against its quota. Owners only (404 otherwise); read-only keys only list.
- Per-VM snapshot limit: `max_snapshots_per_vm` in the policy (default 20, 0 turns snapshots off) and per tenant in its
  quota. Optional `snapshot_gib_per_hour` price adds a "Snapshot storage" line to statements.
- Activity log targets name the snapshot; new notifications `vm.snapshot`, `vm.restored`, `vm.cloned`.
- Console: a Snapshots section in the VM details (take, list with time and size, restore and delete with confirmation,
  new VM from a snapshot) and a Clone sheet; snapshot fields in the price list, tenant quota and policy.
- `fluxctl fleet snapshot|snapshots|restore|snapshot-rm|clone`.
- Node (`fluxctl serve`): disk-only `vz` snapshots (`POST /v1/vms/{id}/snapshot {"memory": false}`, any VM state),
  which restore by booting cold; restoring a running `vz` VM stops and restarts it instead of refusing; clones from a
  snapshot (`POST /v1/vms/{id}/clone {"snapshot": …}`), and clones of macOS `vz` guests (hardware model and auxiliary
  storage copied, new machine identifier); snapshot lists say whether each has memory (`has_memory`). The simulated
  Mac (`sim-node`) supports all of it.

### Added: persistent volumes (fleet)
- Disks that keep their data when the VM using them is deleted. `POST /fleet/volumes` (`name`, `size_gib` 1-2048,
  optional `node`) makes a sparse raw file on one Mac through its `fluxctl serve` (new `/v1/volumes` routes); a launch
  with `"volumes": ["name"]` lands on that Mac and gets each volume as a virtio disk the guest finds at
  `/dev/disk/by-id/virtio-<volume id>`. Deleting the VM detaches it. Linux `vz` guests only.
- A volume in use cannot be deleted, resized or attached twice (`409`); resize only grows, while detached. Tenants see
  only their own volumes; `max_volume_gib` caps a tenant's total; the price list's `volume_gib_per_hour` bills them;
  `volume.created` and `volume.deleted` notifications.
- `fluxctl fleet volumes|volume-create|volume-rm|volume-resize` and `fleet launch --volume NAME`; a Volumes page in the
  console (create, resize, type-the-name delete) and a volume picker in Launch VM. The simulated Mac serves volumes
  too. See `docs/mac-cloud-tenancy.md#volumes`.
- Security: a tenant's launch may no longer name `apple.extra_disks` (any host file, device or NBD server on the Mac);
  tenants attach storage as volumes. On the node, `policy.allowed_image_dirs` now applies to extra disks at create too
  (the host's volumes directory is allowed), a volume file already used by another VM is refused, and a clone does not
  take its source's volumes.

### Added: SSH and port tunnels to VMs through central
- `fluxctl fleet ssh [user@]<vm> [-- ssh args]` runs the system `ssh` with a `tunnel-stdio` ProxyCommand;
  `fluxctl fleet tunnel-stdio <vm> <port>` relays stdin/stdout; `fluxctl fleet port-forward <vm> <local>:<remote>`
  opens a tunnel per local connection; `fluxctl fleet tunnels [close <id>]` lists and closes them.
- Central: `GET /fleet/vms/{node}/{id}/tunnel?port=N` (WebSocket; owner only, not read-only keys), relayed to the
  node's new `GET /v1/vms/{id}/tunnel` with the fleet token; `GET /fleet/tunnels` and `DELETE /fleet/tunnels/{id}`.
  The node connects only to the guest (usernet forward, netns, or the guest's NAT/DHCP address), never to loopback.
- Policy `tunnels`: allowed ports (default 22 and 1024-65535), idle timeout (60 minutes), open tunnels per tenant
  (20). Opening and closing, with bytes each way, are in the activity log. Catalog images take an `ssh_user`.
- Console: a Connect section in the VM details (copyable commands and an SSH config block), a Tunnels page (per tenant
  for the operator, with Close), and the tunnel rules on the Policy page. The simulated Mac echoes tunnel bytes.

### Added: warm pools, so launches (macOS CI jobs above all) start in seconds
- A pool keeps `min_ready` VMs of a catalog image booted and idle (`/fleet/pools`). A `POST /fleet/vms` that names a
  pool (`"pool"`), or whose image and size match one the caller may use, takes a ready VM instead of booting one: central
  renames it, applies the launch's TTL and answers with `"warm": true`; the pool boots a replacement. The pick is atomic
  under the tenancy lock, so concurrent launches never share a VM. Launches that need cloud-init, networks or disks boot
  as before.
- Tenant pools run on the tenant's leased Macs and count against its quota; shared (operator) pools run on Macs nobody
  leases, are in no quota, and are billed to whoever takes a VM from the moment it is taken (`billed_from` in the
  ledger, used by metering and statements). Tenants cannot take macOS VMs from shared pools while
  `require_lease_for_macos` is on, or any while `isolate_tenant_networks` is on.
- A reconciler on the HA leader (every 5 s, `FLUXVM_WARM_POOL_INTERVAL_SECS`) replaces warm VMs that fail, stall or sit
  on a Mac the pool may no longer use, trims extras, respects leases, drains, scrubs and Apple's two macOS guests per
  Mac, backs off after failures, deletes taken VMs whose TTL ran out, and logs replacements and failures as `warm-pool`.
- `GET /fleet/pools/{name}[/status]`: ready, booting, claims in the last 24 hours and average claim time. `GET
  /fleet/vms` marks warm (`warm_pool`, `warm_state`) and taken (`claimed_from`) VMs.
- `fluxctl fleet pools|pool-create|pool-set|pool-rm`; the console's Warm pools page (cards with ready/booting dots, a
  min-ready stepper, claim stats, create and launch sheets, delete with confirmation), "Warm, ready" tags in the VM
  list and "Started instantly from warm pool …" on launch. `gha-runners` pools take VMs from a warm pool with
  `"vm": {"pool": "…"}` and `launch: exec`. The simulated Mac supports `PATCH /v1/vms/{id}`. See `docs/warm-pools.md`.

### Added: console sign-in with SSO, and team members with roles (fleet)
- `fluxvm-agent central --oidc-issuer … --oidc-client-id … --public-url …` turns on OpenID Connect sign-in for the
  console: authorization code flow with PKCE, `state` bound to the browser, ID token verified against the provider's
  JWKS (RS256/384/512, PS256/384/512, ES256/384) with `iss`, `aud`/`azp`, `exp`, `nonce` and `email_verified` checks.
  Routes `GET /auth/config|login|callback|session`, `POST /auth/logout`.
- Sessions: random token stored hashed in the tenancy state (survives restarts and HA failover), sent as an `HttpOnly`,
  `SameSite=Lax` (and `Secure` over https) cookie, 12 hours by default. Changes made with the cookie need the console's
  `X-FluxVM-Console` header and a same-origin `Origin`.
- Members per tenant with roles `viewer`, `member`, `admin`, `owner`, enforced by central on every request and applied
  at once (`GET/POST /fleet/tenants/{id|me}/members`, `PATCH/DELETE …/members/{email}`). Operators sign in with the
  emails given by `--sso-operator` or the policy's `operator_emails`. An email nobody added is refused with a page.
- The activity log records the person's email (`user`) for changes made in a session, and each sign-in.
- Console: **Sign in with …**, the signed-in person and **Switch team** in the side footer, a **Members** page (add with
  a role, change a role, remove), members in a tenant's details for the operator, and actions a role cannot take hidden.
- `fluxctl fleet members | member-add <email> --role | member-role <email> <role> | member-rm <email>`.
  See `docs/mac-cloud-tenancy.md`.

### Added: self-service sign-up and Stripe invoices (fleet)
- Sign-up: with `signup_enabled` in the policy, anyone can create a tenant from the console's sign-in page or
  `fluxctl fleet signup` (`POST /signup`, no token). It gets `signup_default_quota`, its email is kept as
  `owner_email`, and the token is shown once. Checks the ID, email shape and optional allowed domains; one account per
  email; 5 sign-ups an hour per client address and 100 in all. `GET /signup/config` says whether it is open.
- Stripe (`--stripe-secret-key-file` or `STRIPE_SECRET_KEY`, `--stripe-webhook-secret-file`, `--public-url`): a
  customer per tenant, created at sign-up or when the operator turns invoicing on (`PUT /fleet/tenants/{id}/billing`).
  `POST /fleet/billing/invoices?month=YYYY-MM` (operator, `fluxctl fleet invoice-run`) turns each statement into an
  invoice, amounts in the currency's smallest unit (zero-decimal currencies such as JPY handled), with an idempotency
  key per tenant, month and step and a stored record, so a second run bills nobody twice. Optional run on the 1st
  (`billing_auto_invoice`, off by default).
- Tenants list invoices with a Pay link (`GET /fleet/billing/invoices`, `fluxctl fleet invoices`) and save a card with
  Stripe Checkout in setup mode (`POST /fleet/billing/payment-method`). `signup_require_payment_method` holds new
  tenants' leases and VM launches (`402`) until they do.
- `POST /stripe/webhook` checks `Stripe-Signature` (HMAC-SHA256, 5 minutes tolerance) and follows invoice status;
  a failed payment notifies the tenant (`billing.payment_failed`). Optional suspension of tenants with invoices unpaid
  for N days (`billing_suspend_unpaid`, off by default), lifted when paid.
- Console: "Create an account" on the sign-in page, the sign-up sheet and a token screen that cannot be dismissed
  before the token is stored; Invoices and Payment method on Billing; "Create invoices for <month>" with per-tenant
  status for the operator; owner email, Stripe customer link and invoicing switch in the tenant details; Sign-up and
  Invoices settings in Policy. See `docs/mac-cloud-billing.md`.
- Central now serves with the client address available (`ConnectInfo`), for the sign-up rate limit.

### Changed: the cloud platform features work together (fleet)
- Central's request checks run in one order: public routes (`/auth/*`, `/signup*`, `/stripe/webhook`; `GET /metrics`
  checks its own token), then the token, API key or SSO session, operator-only routes, read-only keys, the member's
  role, and the sign-up payment-method requirement, which now also covers clones, volumes and warm pools.
- SSO roles know the new routes: members take snapshots, clone, open tunnels and manage volumes; warm pools, closing
  tunnels and payment methods need an admin; viewers see usage graphs and invoices but open no tunnel. The console
  hides those actions by role too.
- A sign-up's email becomes the tenant's owner on its first SSO sign-in, while the tenant has no members yet.
- A launch with volumes never takes a warm VM; a tenant with a warm pool cannot be deleted until the pool is, and its
  console sessions end with it.
- SDK and Terraform: `fleet.Pool` reads central's `size` and `status` (`VCPUs`, `MemoryMiB`, `Ready`, `Total` are filled
  from them); `fluxvm_pool` replaces the pool when `image`, `vcpus` or `memory_mib` change and checks names of 1-40;
  `fluxvm_volume` checks 1-2048 GiB and central's name rule. Snapshots and clones are in `schemas/fleet-openapi.yaml`.

### Added: per-disk QEMU I/O, virtio-blk and vhost-user-blk data disks
- `io` on data disks (`POST /v1/vms/{id}/disks`, `data_disks`) and `root_disk_io` on create: `bus` (`scsi`,
  `virtio-blk`, `vhost-user-blk`), `aio` (`io_uring`, `native`, `threads`), `cache`, `iothread` and `queues`.
  `fluxctl disk attach --bus --aio --cache --iothread --queues`. Stored per disk in `disks/<name>.io.json`.
- Live virtio disks hot-add onto root ports reserved at create (`disk_hotplug_ports`, default 4, at most 16). VMs
  created earlier keep their device layout.
- A `vhost-user-blk` disk is served by its own `qemu-storage-daemon`, ended with the VM. Live resize and
  hibernation refuse these disks; live and CBT backups leave them out.
- `GET /v1/capabilities` reports `host.io_uring`, `host.vhost_user_blk` and `host.nvme_multipath`. The VMM seccomp
  filter allows io_uring.
- Disks on host block devices (an NVMe-oF namespace, an RBD map) are put on the VM's device-cgroup allowlist at
  boot and before a live attach. Before, QEMU got `Operation not permitted` opening them on the eBPF dataplane. An
  attach that would overflow the 8-entry allowlist is refused.
- Lab-tested from Kairon (`scripts/lab-nvmeof.sh`, kernel 7.0, QEMU 10.2): booted a VM from an nvme-tcp namespace
  in place, hot-added a virtio-blk disk (io_uring, cache none, iothread, 2 queues) and a vhost-user-blk disk (2
  queues), and kept it running through a path loss.

### Added: control VMs from the fleet console and `fluxctl fleet`
- Power: Start, Stop, Restart, Pause and Resume on a VM through central (`POST /fleet/vms/{node}/{id}/{start|stop|
  restart|pause|resume}`), in the VM details and as `fluxctl fleet start|stop|restart|pause|resume <vm>`. Stop and
  Restart ask for confirmation in the console.
- Interactive screen: "Control" in the Screen panel sends clicks, scrolling and typing to the guest
  (`POST /fleet/vms/{node}/{id}/input`, 1-200 actions per call). Keystrokes are not written to the activity log.
- Console log: `GET /fleet/vms/{node}/{id}/logs` (capped at 4 MiB), in the VM details and `fluxctl fleet logs <vm>`.
- Same rules as the rest of `/fleet`: a tenant reaches only its own VMs (404 otherwise) and read-only API keys can read
  logs but not control anything. The simulated Mac (`sim-node`) powers VMs, draws typed text and has a log.

### Added: prices, statements, budgets, notifications and signed webhooks (fleet)
- The operator sets a price list (Mac classes, VM time on shared hosts); central turns metered use into monthly
  statements per tenant (`GET /fleet/billing`, CSV with spreadsheet-formula guard, forecast for the current month) and
  tenants set a monthly budget that warns at 80% and when over. A lease keeps the price it started with.
- Central records notifications (`vm.*`, `lease.*`, `budget.*`, operator-only `node.*`/`drain.done`) and sends them to
  webhooks signed with HMAC-SHA256 (`X-FluxVM-Signature`), retried three times. Tenant webhooks must be `https` and
  reach a public address, pinned at connect time; operator webhooks may go anywhere.
- `fluxctl fleet prices|bill|budget|notifications|webhooks`, and console pages for each. See `docs/mac-cloud-tenancy.md`.

### Fixed: an operator's forced lease release did not notify the tenant
- `lease.released` took its tenant from the caller, so a release by the operator had none and reached neither the
  tenant's bell nor its webhooks. It now takes the lease's tenant.


### Fixed: incident bundle directories were world-readable
- `diagnostics_dir` and its per-VM and per-bundle directories are now created, and tightened if they exist, with mode
  0700. They inherited the umask (0755), so on a multi-user host other local users could read bundles and guest memory
  dumps. Incident bundles are now also in the README feature table, `docs/index.md` and `docs/operations.md`.

## 0.4.3 (2026-10-12)


### Added: incident bundles
- `POST /v1/vms/{id}/diagnostics` starts a job that collects the VM record, cgroup and PSI files, the console log,
  QMP state (status, CPUs, memory, block, migration, PCI, chardevs and more), dataplane status, flows, drops, tc and
  BPF state of the VM's interface, host memory and info, and optionally a packet capture into
  `<diagnostics_dir>/<id>/<token>/bundle.tar.gz`. `GET .../diagnostics/{token}` reports the job with per-section
  results; `.../bundle` downloads it. `fluxctl incident`.
- `memory_dump: true` writes a QEMU `dump-guest-memory` ELF next to the bundle (guest paused while it is written),
  reports its size, sha256 and pause time, and serves it at `.../memory-dump`. Limited by
  `diagnostics_max_memory_dump_mib` (default 16384) and free space.
- Secrets are fingerprinted by default (`redact: false` keeps them). The last five bundles per VM are kept. See
  `docs/diagnostics-bundle.md`.

### Added: named API keys per tenant
- A tenant can hold up to 50 named keys besides its primary token (`GET/POST /fleet/tenants/me/keys`,
  `DELETE .../keys/{id|name}`; `fluxctl fleet keys`; an API keys page in the console). Each has a name, an optional
  expiry and a read-only flag, is shown once and stored only as a hash, and is revoked on its own. The activity log
  names the key behind each action. Only the primary token (or the operator) creates and revokes keys, so a leaked CI
  key cannot mint more; a read-only key is refused every change with 403.
  Tried against the three-Mac simulation (read-only, expiry-free and revoked keys, key-minting-key and
  `/fleet/register` attempts all refused as intended); not on real Macs.


### Added: live VM screen and an activity log, in the console and `fluxctl fleet`
- `GET /fleet/vms/{node}/{id}/screen` returns a picture of a VM's display through central (the owner or the operator
  only, image types only, never cached), shown live in the console's VM panel and saved by `fluxctl fleet screen`.
- `GET /fleet/events` is an activity log of every change made through central: who, what was created or deleted, and
  the result, including refused attempts at operator routes. A tenant sees only its own; the operator can filter by
  `tenant`. Request bodies are not stored (only the name of what was created), command text is never recorded, and
  page views are not logged. The log is a file in central's state directory (`fleet-audit.jsonl`).
  Tried against the three-Mac simulation, with two tenants for the isolation checks; not on real Macs.

### Changed: console pickers, networks and usage
- Image and network choices are larger cards with a selected mark, checkboxes are drawn properly (they rendered as a
  dark block), Macs on a network are chips, and Usage shows where VM hours went (macOS or Linux), two decimals under an
  hour so a short run is not `0.0`, and a note that a lease in progress adds its 24-hour minimum when released.


### Added: `fluxctl fleet` for tenants and operators
- `fluxctl fleet status` (a tenant's quota, Macs and next step, or the operator's fleet health), `launch --image` from the
  catalog, `run <vm> -- cmd`, `rm`, `images` and `networks` (list, show, create, delete, rotate, add-mac, remove-mac),
  with human output on a terminal and JSON when piped. VMs are found by name or ID prefix. Point it at central with
  `--central`/`CENTRAL_URL` and `--token`/`FLUXVM_AGENT_TOKEN` ([docs/mac-cloud-tenancy.md](docs/mac-cloud-tenancy.md)).
  Tried against the three-Mac simulation (`scripts/fleet-sim.sh`) as tenant and operator, not against real Macs.

### Fixed: a Mac's heartbeat reported zero macOS guests
- `fluxvm-agent node` counted macOS guests from a `state` field that `GET /v1/vms` does not return (it returns `status`),
  and looked for a `starting` value that does not exist (`creating` does), so a real Mac always reported 0 and central's
  two-guest placement limit never applied to real nodes. The simulator emitted both keys, which hid it. The count now reads
  `status` (`creating`, `running`, `paused`).


### Changed: console visual polish
- Status shows as a pill, the lease ring shows the hours left in the 24-hour minimum (it read as an empty disc at the
  start), each Mac card carries vCPU and memory use bars, tiles lift on hover (not with Reduce Motion), empty states are
  calmer, VMs without a catalog image show their disk name, and the theme button says what it is ("Theme: Auto").
- Fixed: "Healthy Macs 3 of 3" drew its full bar red, as if over quota.

### Added: `scripts/bench-macos-pool.sh`
- Times macOS warm-pool checkout and return over N rounds (min/median/max) and samples runner RSS, against a local
  `fluxctl serve` on a Mac. Checked against a stub server only; not yet run against real guests.



### Added: fleet console as a cloud UX, image catalog, tenant view of leased Macs
- The `/console` web console is rebuilt as a cloud UX: overview with quota bars and your Macs, My Macs, virtual machines,
  networks, images to launch from, usage, search and a command bar ([docs/mac-cloud-tenancy.md](docs/mac-cloud-tenancy.md#console)).
- `GET/PUT/DELETE /fleet/images[/{name}]`: an operator-managed image catalog (tenants read, the operator writes).
  `GET /fleet/nodes/{name}` for a tenant returns only a Mac it leases, and only size, free capacity and Apple
  capabilities. The operator tenant list carries each tenant's current use. A tenant's unreachable-node list is limited
  to its own Macs and carries no error text.
- Known limit: the catalog returns each image's disk path on the Macs to tenants, because the console puts it in the
  create request; resolving the name on the server would remove that.

### Added: grow a stopped vz VM's root disk
- `PATCH /v1/vms/{id}/disks/root` (`fluxctl disk resize <id> root --size-gib N`) now works on the `vz` backend for macOS
  and Linux guests: the VM must be stopped, the size is an absolute grow-only target, and `apple.asif_overlay` VMs are
  refused. It extends the sparse file only; the guest still has to grow its own partition or APFS container
  (`diskutil apfs resizeContainer`), which is not automated and not verified on hardware ([docs/macos.md](docs/macos.md)).
- A third macOS guest is refused at create and at start with 409 (Apple allows two per Mac); this used to fail late
  with a raw VZ error.

### Added: simulated Macs and a one-command fleet demo
- `fluxvm-agent sim-node` registers a simulated Mac with central (capacity, heartbeats, simulated macOS guests, overlay
  config), and `scripts/fleet-sim.sh` runs a central plus three of them: a tenant leases a Mac, starts two macOS VMs
  (a third is refused at Apple's two-guest limit), runs a command and creates a private network

pple's two-guest limit), runs a command and creates a private network

  ([docs/fleet-quickstart.md](docs/fleet-quickstart.md)). No Macs or real guests are involved, so it exercises central,
  tenancy, scheduling, overlay allocation and the console, not virtualization.

### Added: fleet web console, overlay key rotation, HA lock release
- `GET /console` on central is a web console for the fleet: a tenant token shows your leases, VMs, private networks and
  usage (lease or release a Mac, delete VMs, create networks); the fleet token adds nodes (cordon, drain, scrub),
  tenants and every tenant's usage ([docs/mac-cloud-tenancy.md](docs/mac-cloud-tenancy.md#console)).
- Cross-Mac overlay keys have epochs. `POST /fleet/overlays/{name}/rotate` issues a new key and the reconciler rotates
  keys older than `overlay_key_rotation_days` (default 30, `0` disables); the previous key stays valid until the next
  rotation, and the switch reloads keys without restarting. The epoch is authenticated, and replays are checked at send
  time ([docs/cross-mac-networks.md](docs/cross-mac-networks.md#key-rotation)).
- A leader central releases the HA lock on Ctrl-C or SIGTERM, so a standby takes over at once instead of after the TTL.
  Not verified across two Macs.


### Added: `POST /v1/branches/prune` (`fluxctl branch prune`)
- Remove branches by policy: keep the newest N, older than a cutoff, scoped to a VM or a name prefix. A dry run unless
  `dry_run: false` (`--yes`); an empty policy is refused; a branch labelled `fluxvm.dev/keep: "true"` is never removed.
  Verified on an M4 (dry run, keep label, real prune, CLI).

### Added: `branch diff`, `branch export`, `branch import`
- `GET /v1/branches/{a}/diff/{b}` compares two branches (sizes, lineage, labels). `POST /v1/branches/{id}/export` writes
  a branch to an owner-only bundle directory and `POST /v1/branches/import` makes a new branch from one (both admin).
  The bundle carries the agent token like the disk; a saved state restores only on a Mac of the same model and a
  compatible macOS. Round trip covered by unit tests; not tried across two Macs.

### Fixed
- Raw base images are cloned with the macOS-safe copy on every backend (`cp --reflink` is GNU-only).



### Added: virtual networks (eBPF routing, Geneve overlay, SNAT, floating IPs)
- A `tap` NIC with `vnet` (`{vni, ip, prefix_len, gateway}`) joins a VNI-isolated IPv4 network routed entirely in eBPF:
  no bridge, no per-network device, no iptables. Same-host guests are routed tap to tap; other hosts are reached through
  one collect-metadata Geneve device (`fvgnv0`, UDP 6081). The gateway exists on every host and answers ARP and ping.
  Guests can only send from their own address. The guest gets its address, gateway and MTU 1450 through cloud-init.
- `PUT /v1/network/vnets/{vni}` applies a network (CIDR, gateway, endpoints on every host, uplink, SNAT address,
  floating IPs); `GET` lists and `DELETE` removes it (refused while a VM here is attached). Capability `host.vnet`.
- Egress SNAT to the uplink address (ports 61000-65534, LRU flow table, no TCP state machine) and 1:1 floating IPs. The
  uplink program runs first in the TCX chain (`fluxvm-tcx attach-first`, ahead of Cilium's `cil_from_netdev`), passes
  everything else untouched, and is detached with the last network that uses it.
- IPv4 only, no TTL decrement, no load balancing inside a network, no VM-edge policy on vnet VMs, NIC hotplug refused.
  The root-gated `vnet_netns` test covers two netns-simulated hosts over Geneve; same-host routing, isolation and SNAT
  also ran with real QEMU guests through Kairon on one node. Cross-host on real hardware has not run. See
  `docs/virtual-network.md`.


## 0.4.2 (2026-10-12)

### Added: cross-Mac private networks (encrypted UDP overlay)
- One `apple.networks` private network can span several Macs: the `fluxvm-vz-switch` of the same network on each Mac
  forms a full mesh and carries Ethernet frames over UDP sealed with AES-256-GCM under the network's key (replay window,
  authenticated peers only, MAC learning with split horizon, no MAC spoofing). Central allocates the subnet, key and peers
  per tenant and node agents sync them into a per-Mac `overlay.json`. Use an `mtu` of at most 1440 on a 1500-byte
  underlay (60 bytes of overhead). See `docs/cross-mac-networks.md`. Unit-tested; not verified between two real Macs.

### Added: highly available central (`fluxvm-agent central --ha-redis`)
- Several centrals can share one Redis (`--ha-redis`, `--advertise-url`, `--ha-ttl-secs`, `--ha-cluster`). A Lua-scripted
  leader lock with a TTL is renewed every third of it; a standby takes over once a dead leader's lock lapses. Leadership is
  a lease that ends before the lock does, so a hung Redis or a starved task cannot leave an ex-leader serving. Tenancy and
  the node registry are mirrored, every write is fenced by the lock in the same Lua step, and a new leader loads the
  mirrored state before it serves. Standbys answer 503 naming the leader; `GET /fleet/ha` and `/fleet/ha/leader` need no
  token. `fluxvm-agent node --central a,b` fails over between centrals. See `docs/fleet-ha.md`.
- Tested with an in-memory store and, with `FLUXVM_TEST_REDIS` set, against real Redis (lock, fencing, hand-over). Redis
  Cluster and a multi-central failover under load are not verified.

### Added: Developer ID signing, notarization and Tart image import
- `scripts/package-macos.sh` signs with a Developer ID identity and notarizes when the signing secrets are present, and
  ships the runner as `FluxVMRunner.app` when a provisioning profile for `com.apple.vm.networking` is supplied
  (`docs/macos-signing.md`). Without the secrets the package is ad hoc signed as before. Not yet exercised with real
  certificates.
- `fluxctl vm-image pull` accepts Tart images and converts them into FluxVM bundles.

### Added: Mac cloud (tenants, 24 h host leases, OCI VM images, GitHub Actions runners, drain, metering)
- `fluxvm-agent central` can run as a shared Mac cloud: tenants with hashed tokens, quotas and route allow-lists; whole-Mac
  leases of at least 24 h (the macOS licence's rule); a VM ledger; drain (`cordon`, `evict-ephemeral`, `reschedule`);
  scrub before reuse; `GET /fleet/usage` metering (JSON or CSV). `fluxctl fleet tenant|lease|drain|usage|...`.
  See `docs/mac-cloud-tenancy.md`.
- VM images as OCI artifacts (`fluxctl vm-image push|pull`): zstd chunks, zero chunks skipped, sparse atomic pulls with
  every digest checked, per-VM identity never pushed (`docs/vm-images.md`).
- `fluxvm-agent gha-runners`: one fresh VM per queued job through JIT runner configs, deleted after the job; GitHub lists
  are paginated and an optional `workflow_job` webhook starts and retires runners at once
  (`docs/github-actions-runners.md`).
- A create's quota is reserved from the check until the node answers, so parallel creates by one tenant cannot overshoot;
  with tenants present an unknown token is refused even without `--token`. `policy.isolate_tenant_networks` (off by
  default) puts each tenant's `vz` VMs on their own vmnet network.
- Two Macs, GHCR pulls, per-tenant vmnet and webhook mode were not verified on hardware.

### Added: changed-block-tracking backups to S3 (`POST /v1/vms/{id}/cbt-backup`, `cbt-restore`, `/v1/cbt/synthesize`)
- Incremental QEMU backups with persistent dirty-bitmap checkpoints into zstd qcow2 layers uploaded to an S3 object store
  (optionally AES-256-GCM encrypted, Object Lock honoured). The parent checkpoint is dropped only after the upload, so a
  failed run loses no writes. Restore stacks the chain; synthesize consolidates a chain into a synthetic full so retention
  can delete old layers. Jobs persist and report failed after a restart. Verified against QEMU 10.2.

### Added: balloon, host memory pressure, NUMA and PCI topology (QEMU)
- `CreateVmRequest.balloon` adds a virtio-balloon with free-page reporting; `POST /v1/vms/{id}/balloon` and
  `GET /v1/vms/{id}/memory` cover QEMU VMs; `GET /v1/host/memory` reports MemAvailable and memory PSI.
- `GET /v1/host/topology`: NUMA nodes (CPUs, memory, hugepages, distances) and placeable PCI functions with IOMMU groups.
  `CreateVmRequest.numa` binds guest nodes to host nodes and pins vCPU threads; `POST /v1/host/pci/bind|release`.

### Added: `GET /v1/host/storage`
- Where disk space goes: the state volume's free space and, per VM, per branch and for the image cache, allocated and
  logical bytes (sparse files count what they occupy). Allocated bytes are upper bounds, since copy-on-write clones share
  blocks; free space is what is really left. Used by the Velora Control Centre's Storage pane.

### Fixed: fork and branch-start quotas are checked as one atomic batch
- A fork of N children was priced as N separate checks of one VM against an unchanged ledger (the API loop) for **API
  token quotas**, and host and tenant checks read the ledger without holding anything, so two forks racing each other (or
  a fork and a create) could both be admitted into room that only one fits. The batch is now admitted and reserved in one
  step under the store lock (`QuotaLedger::reserve_batch`): host, tenant and token limits are priced for all N children,
  creates and other forks see the reservation, and it is released when the children are recorded or the fork failed. A
  reservation left by a crash is cleared when the daemon starts. `quota.deny` events for a refused fork carry
  `scope=fork`, the machine and the count. The fork and branch-start plans use the same check without reserving.
  Verified on an M4: with `max_memory_mib_host = 7000` and a 2 GiB parent, two simultaneous `count: 2` forks admitted
  exactly one (6 144 MiB) and refused the other whole.

### Added: live egress policy for `apple.usernet` guests (`PUT /v1/vms/{id}/usernet/policy`)
- Change a running usernet guest's allow/deny CIDRs, ports and DNS names without restarting it: the daemon validates the
  change like create, stores it in the VM record, rewrites the gateway's config and signals it (SIGHUP); new connections and
  DNS queries follow the new policy, open ones are not cut. `GET` returns the stored policy. A stale pid file never
  causes a signal to an unrelated process (the pid is checked to be `fluxvm-usernet`).

### Added: jumbo MTU on private networks (`apple.networks[].mtu`)
- `mtu` (1280 to 9000, default 1500) is a property of the network: the first member defines it, later members inherit it or
  must agree. The runner raises the card's `maximumTransmissionUnit`, the guest gets the same MTU through its networkd unit,
  fallback script and seed network-config, and `fluxvm-vz-switch` accepts frames up to 9216 bytes (it dropped anything above
  1600). `GET /v1/vznets` reports `mtu`. Verified on an M4: two guests at MTU 9000, 8972-byte DF ping 3/3. Container sandboxes
  (`oci.networks`) stay at 1500.

### Added: Control Centre endpoints
- `GET /v1/host/overview` and `GET /v1/host/apple/capabilities` (see docs/api.md), consumed by Velora's Control Centre.
- `GET /v1/host/history`: an in-memory hour of host memory and per-VM CPU/RSS at 5 s spacing, so a dashboard that connects
  late has its sparklines at once. Empty after a daemon restart.
- `POST /v1/vms/{id}/fork/plan` and `POST /v1/branches/{id}/start/plan`: refusals (with the real reason) and a memory/time
  bound for a fork or branch start, without doing it.
- The `vm.fork` and `vm.branch.start` events now carry `total_ms` and a per-child `report` (prepare, restore, identity,
  hooks, ready), so a fork can be replayed later from the event log.

## 0.4.1 (2026-10-11)

### Added: Flux Branch (`fluxctl branch`, `/v1/vms/{id}/branches`, `/v1/branches`)
- Named, durable checkpoints of a running vz Linux guest (state and disk as APFS clones, stored outside the VM's workspace),
  startable any number of times with fork's identity reset, token rotation, parallel restore, hooks and readiness. They
  survive the source VM's deletion and a daemon restart, and a VM started from a branch can be branched (`parent_branch`).
  Verified on an M4: create 0.38 s, start of 2 VMs 1.9 s, checkpoint-instant file semantics. Not yet: commit, rebase,
  flatten, diff, MCP tools.

### Changed: fork v2 (`POST /v1/vms/{id}/fork`): strict identity, rotated agent token, parallel children
- **`identity` defaults to `unique`**: the fork fails and every child is deleted unless the guest confirms hostname, machine-id,
  entropy, SSH host keys, cloud-init, DHCP and network state, and the child's agent token is rotated. Before this a failed reset
  was only logged. `best-effort` keeps the old behaviour, `preserve` resets nothing. A guest with no (or an old) agent is reset
  over SSH when reachable, else refused with the missing capability named. **This is a behaviour change for callers whose guests
  lack the agent**: pass `identity: "best-effort"`.
- New request fields `identity`, `network` (`auto`, `isolated`, `none`, `preserve`) and `parallelism`; the response gains `fork`
  with per-child `prepare_ms`, `restore_ms`, identity result and `parent_snapshot_ms`. `fluxctl fork-vm --identity --network
  --parallel` and the MCP `vm_fork` tool carry them.
- vz children are restored up to `parallelism` at a time, admission is checked once for the whole batch before the parent is
  paused, and journal intents recorded from concurrent children no longer race.
- Guest agent: `ResetIdentity` gains SSH host keys, cloud-init, DHCP and network-state resets and `new_agent_token`.
- **Fixed: forked children drew identical random numbers.** All children of one fork resumed the same kernel CRNG state and the
  reset credited entropy without reseeding, so two children got the same machine-id and all of them the same new SSH host key.
  The agent now issues `RNDRESEEDCRNG`. Found by checking uniqueness from inside the guests on an M4.
- **Post-fork `hooks` and `ready`** (`running`, `agent`, `exec`, `tcp`, `http`) with `ready_timeout_seconds`: hooks run as argv
  through the agent after the identity reset, readiness is probed inside each child, and a failure deletes the whole batch.
  `fluxctl fork-vm --hook --ready --ready-timeout`.
- **Fixed: crash recovery on macOS left VMs running.** Rolling back an interrupted operation found VMM processes through
  `/proc`, which macOS does not have, so a `kill -9` of the daemon mid-fork (or mid-create) removed the record and workspace
  and left the runner and guest alive. Recovery now finds Apple runners with `ps` and always stops a fork child's runner
  before deleting its record. Found by killing the daemon on an M4.
- **Crash recovery adopts a fully finished fork** (every child at `identity-reset` and running) instead of deleting running
  work; any other interrupted fork is still rolled back whole. Fork metrics (`fluxvm_fork_*`) are exported.
- Verified on an M4: 4 strict children in 3.6 s; 5 of 5 distinct machine-ids, host keys and tokens. A NAT guest still cannot be
  forked: its state restored onto a usernet NIC leaves the NIC disconnected.

### Fixed: `apple.usernet.mtu` above 1500 had no effect
- The gateway advertised the MTU over DHCP but the file-handle attachment stayed at Virtualization's default 1500, so the guest
  kept 1500 and any jumbo frame was dropped. The runner now sets `maximumTransmissionUnit` to match. Verified on an M4: MTU 9000 in
  the guest and 8972-byte DF pings to the gateway succeed; the published 0.4.0 stays at 1500 and fails them.

### Added: `apple.nat_mtu`
- Lowers the MTU a Linux guest sets on its primary card on the Mac's NAT (576 to 1500) through the seed's network-config.
  Virtualization has no MTU property for NAT attachments, so this cannot raise it. Verified: guest MTU 1400, NAT still works.

### Changed: vmnet and bridged networks are refused up front without the networking entitlement
- A runner without `com.apple.vm.networking` boots a vmnet guest and then reports `Internal Network Error`. The runner's
  `host-capabilities` now includes `vmNetworkingEntitlement` and admission refuses `apple.vmnet` and `apple.bridge_interface`
  with the reason and the alternatives (`apple.usernet`, `apple.networks`). The vmnet broker's kill at launch is explained
  (restricted entitlement, no provisioning profile); it cannot be fixed by signing here.

### Fixed: the host could never choose the macOS guest agent
- Admission refused `agent.enabled` for every macOS guest ("fluxvm-guest-agent is a Linux binary"), and the sandbox path sets it for
  `apple.macos_vsock` guests, so a macOS agent that answered over vsock was never used. It is now accepted with `macos_vsock`
  (still refused without it). Verified on an M4: `exec` through the daemon reached the LaunchDaemon agent as root. Also verified
  on the guest: the PTY shell (with resize), `reset-identity` (hostname), `shutdown`, and the daemon starting by itself after a
  power cycle.

### Added: Homebrew install
- `brew install zyvorai/tap/fluxvm` installs the 0.4.0 Apple-silicon package (`fluxctl`, the signed runner, `fluxvm-vz-switch`,
  `fluxvm-blockd`, `fluxvm-usernet`). The first v0.4.0 build lacked `fluxvm-usernet`, which `apple.usernet` needs next to
  `fluxctl`; the tag was re-cut with it before anything was published.

### Added: fork a running `vz` Linux guest (`POST /v1/vms/{id}/fork`)
- One runner save plus APFS clones, then each child is restored from the same state with the parent's machine identifier and
  MAC. Needs `network.mode = none` or `apple.usernet` without port forwards; macOS guests, extra disks, vmnet/bridged/private
  networks are refused. A child's shared MAC is never recycled. Verified once on an M4: two children in 2.2 s, both resumed at the
  parent's counter and ran independently, the parent unaffected. Identity reset needs the guest agent (not run).

### Verified: FluxDisk encryption and the lazy HTTP base through VZ's NBD client
- On an Apple M4 with a Debian 13 guest: an encrypted overlay and a lazy overlay on an HTTP base read back the base byte-for-byte,
  took a 900 KB `O_DIRECT` write that read back identical after `drop_caches`, and the encrypted overlay file held no plaintext.
  The lazy export fetched 6 MiB before any guest read and nothing on a second read. Structured replies against VZ and
  rebase/resize under a running guest were not run.

### Verified: the macOS guest agent over vsock (`apple.macos_vsock`)
- On an Apple M4 with a macOS 27.0.1 guest: the guest binds `AF_VSOCK`, the host reaches it through the runner's `CONNECT`
  proxy, and the LaunchDaemon agent installed by `crates/fluxvm-guest-agent/macos/install.sh` answers `ping`, enforces its
  token, runs `exec` as root and round-trips files; exec policies are refused as Linux-only. Not run: the PTY shell,
  `shutdown`, `reset-identity`, a reboot with the daemon installed, and `vz_guest` choosing the agent. Still experimental.
- Packaging: `fluxvm-blockd` is now in the macOS package and the Homebrew formula (the daemon looks for it next to `fluxctl`).

## 0.4.0 (2026-10-11)

### Added: native macOS-first VZ base (FluxDisk, usernet, netobs, diskinject, macOS guest agent)
Run on an Apple M4 (macOS 27.x) with a Debian 13 guest; the results, and what was not run, are in the "Hardware verification
log" of `docs/macos.md`. Verified: offline token injection, FluxDisk `overlay` against VZ's NBD client (persistence, byte-identical
base, branch, read-only frozen overlay), usernet (DHCP, ARP, DNS and deny, ICMP, IPv6 SLAAC, TCP, forwards, egress policy,
throughput), netobs through usernet and through the vz-switch bridge (byte-exact on a two-guest iperf3), attestation, loopback
`tcp` vsock services, and the vsock transport to a macOS 27 guest. Not run on hardware: the macOS LaunchDaemon agent, blockd
encryption / lazy HTTP base / structured replies on VZ, many-flow usernet, fast fork on vz, and guests with an overlay on macOS.
- `fluxvm-blockd` (FluxDisk): pure-Rust NBD server for VZ's NBD attachment. Copy-on-write overlays with instant `branch`,
  `rebase`, grow-only `resize`, AES-256-XTS at rest, lazy HTTP range base with a persisted block cache, structured replies and
  parallel requests, IOPS/bandwidth limiter. New `apple.extra_disks` kind `overlay`, served by a supervised blockd per VM.
- `fluxvm-usernet`: userspace NAT gateway over `VZFileHandleNetworkDeviceAttachment` (`apple.usernet`): ARP, DHCPv4, DNS
  (UDP and TCP) with allow/deny, TCP (window scaling, SACK, NewReno) and UDP NAT, outbound ICMP echo, fragmentation, opt-in
  IPv6, egress CIDR/port/domain policy, host-to-guest TCP/UDP forwards, flow-event stream.
- `fluxvm-netobs` and `/v1/netobs/{summary,flows,flows/stream,dns,history,capture,capture.pcap}`: bounded flow table, TCP
  health, DNS/TLS (SNI, JA3/JA4, ServerHello)/QUIC Initial/HTTP-2/h2c metadata with redaction, RED rollups, capped pcap ring
  (off by default, admin-only). Fed by the usernet frame tap and by `fluxvm-vz-switch` through a bridge socket.
  `FLUXVM_NETOBS=off` disables it.
- `fluxvm-diskinject`: offline ext4 writer for raw Linux guest disks on macOS; the vz agent token is injected before launch
  with a cloud-init fallback.
- `apple.macos_vsock` (experimental): vsock device for macOS guests plus a macOS-buildable `fluxvm-guest-agent` and LaunchDaemon;
  SSH remains the fallback. The vsock transport is verified on a macOS 27.0.1 guest; the LaunchDaemon agent has not been run.
- `apple.root_caching` / `apple.root_sync`, runner control preconditions, display resize, per-feature minimum macOS in refusals,
  loopback-only `tcp` vsock services (local model server), `fluxvm_vm_runner_*` metrics, a signed boot manifest in the
  `metadata` vsock service (a host claim, not a hardware root of trust).
- Not done: NAT MTU (not in the SDK for NAT attachments), fast fork on vz (needs hardware).

### Fixed during hardware verification
- A stopped VM's pause, resume and balloon now answer 409 "start it first" instead of a runner error.
- VM accounting attributes the `com.apple.Virtualization.VirtualMachine.xpc` service process to its runner.
- usernet: TCP was sent to the broadcast MAC when the guest's MAC was pinned; upload is paced to the host queue (3-4 MB/s with
  2100 retransmits became about 9 MB/s with none).
- netobs: every frame lost between a switch and the observer is counted (`bridge_dropped{reason}`, `switch_forward_dropped`),
  flows are oriented by the handshake, and a restarted daemon binds its bridge again for a switch that outlived it.
- Guests with `apple.networks` plus cloud-init took 2 minutes to boot: private cards are now static entries in the seed's
  `network-config`, so `systemd-networkd-wait-online` no longer waits on them.

### Verified: `apple.asif_overlay` on a Linux guest
- `scripts/vz-asif-overlay-live-test.sh`: on macOS 27.2 a 64 MiB guest write grows `disk-overlay.asif` and leaves the base `root.raw`
  byte-identical. The docs no longer list the overlay as unverified (macOS guests with an overlay were not run).

### Added: `apple.usb_controllers` and `usb_bus` (several USB buses on a `vz` guest)
- `"apple": {"usb_controllers": 2}` (or `fluxctl create --usb-controllers 2`; 1-4, implies `usb_controller`) gives the guest that
  many XHCI controllers. A USB disk hot-attached with `"usb_bus": N` (`fluxctl disk attach --usb-bus N`) joins bus N (0-based);
  detach now finds the device on whichever controller holds it (it only looked at the first before). Disks present at boot are
  placed by Virtualization.framework. Verified on Debian 13 with `scripts/vz-usb-buses-live-test.sh`: two disks hot-attached on
  different buses are both visible and sit on different USB buses; bus 2 of 2 and 9 controllers are refused. The guest lists one
  more XHCI controller than configured (3 for 2). Physical USB passthrough still uses bus 0.

### Added: `apple.vsock_services` (guest→host vsock beyond the egress proxy and self-control)
- `"apple": {"vsock_services": [{"port": 5001, "builtin": "metadata"}, {"port": 5002, "builtin": "telemetry"},
  {"port": 5003, "socket": "echo"}]}` (or `fluxctl create --vsock-service 5001=metadata --vsock-service 5003=socket:echo`).
  `metadata` returns one JSON line (id, name, vcpus, memory_mib) and closes; `telemetry` appends the guest's bytes to
  `<workspace>/telemetry.log` (8 MiB cap, then dropped); `socket: NAME` relays to `/tmp/fluxvm-<uid>/<vm id>.svc-NAME`, a socket
  the host operator runs, so a spec can never name an arbitrary host path. Only listed ports answer; 22, 3128, 7790 and 7791 and
  ports below 1024 are refused, at most 16 entries. Verified on a Debian 13 guest with `scripts/vz-vsock-services-live-test.sh`
  (all three kinds, an unlisted port stays closed).

### Fixed: `POST /v1/vms/{id}/clone` on the `vz` backend
- A `vz` clone is now an APFS copy (`cp -c`) of the stopped VM's raw disk instead of a `qemu-img convert` to qcow2 (which the
  clone's create then converted back to raw). It is instant and no longer needs `qemu-img` on the Mac, where it is usually not
  installed. A cloud-init hostname equal to the source's name becomes the clone's name. macOS guests are refused with a pointer
  to template clones. Verified on an Apple M4 (macOS 27.2) through Velora's `--selftest fluxvm`: the clone boots on `vz`, keeps
  the source's files and answers to its own hostname.

### Fixed: `GET /v1/vms/{id}/logs?follow=true` stalls in URLSession clients
- The stream now sends `X-Content-Type-Options: nosniff` and `Cache-Control: no-cache`. Without them URLSession held back the first
  512 bytes of the `text/plain` body for content sniffing, so a quiet console showed nothing in Swift clients.

### Added: `image: "macos"` installs from Apple's newest restore image
- With `apple.install`, the image name `macos` (in `image` or `apple.media`) is resolved through the runner's new `latest-ipsw`
  command (`VZMacOSRestoreImage.fetchLatestSupported`), downloaded once over HTTPS and cached as `images/macos-<build>.ipsw`.
  `GET|POST /v1/host/apple/ipsw` and `fluxctl vz ipsw [--download]` show or pre-fetch it. Only the metadata lookup was run on
  hardware (macOS 27.0.1, build 26A434); a download attempt was stopped at 21.9 of 26.6 GB because the 23 GiB USB drive it was writing to could not hold the rest.
  The IPSW is 26.6 GB (not ~15 GB); the download now checks free space first and resumes a partial file.

### Added: `fluxctl create` flags for `apple.*`
- `fluxctl create --name N --image I` builds a `vz` request without a spec file, with `--guest`, `--install`, `--display
  WxH[@PPI]`, `--displays`, `--window`, `--rosetta`, `--clipboard`, `--microphone`, `--mute`, `--nested-virtualization`,
  `--usb-controller`, `--asif-overlay`, `--recovery`, `--bridge` and `--provision-*`; flags also override a `--spec` file.
  MCP `vm_create` now lists the `apple.*` fields.

### Added: runner-only `vz` device state reachable over REST, CLI and MCP
- `GET /v1/host/apple` and `GET /v1/vms/{id}/vz/{secure-boot,custom-virtio,usb,usb/physical}`, plus
  `POST .../vz/custom-virtio/reset` and `POST .../vz/usb/physical {"registry_id"}` (admin), with `fluxctl vz
  host|secure-boot|custom-virtio|usb` and read-only MCP `host_apple_capabilities` and `vm_vz_status`. These runner commands
  existed but had no route.
- The capability matrix no longer says data disks are "not implemented" (use `apple.extra_disks`) or that vmnet is limited to
  one network per VM; `disk attach` logs when a running `vz` VM will only see the disk at its next boot.

### Added: agents drive a `vz` VM's screen (PR #214)
- `GET /v1/vms/{id}/screenshot` (PNG, scaled with `?max_width`) and `POST /v1/vms/{id}/input` (type, key with modifiers, move,
  click, double/right/middle click, drag, scroll; batches of up to 100 validated before anything is sent), with `fluxctl
  screenshot`/`input` and MCP `vm_screenshot` (image content, read-only) and `vm_input` (write). Works for Linux and macOS
  guests without a console window or host Screen Recording/Accessibility permission. Verified on an Apple M4 (macOS 27.2) with a
  Debian 13 guest: console login by typing, Ctrl+C, and clicks, drag and scroll checked with evdev in the guest, before and after
  a reboot and a stop/start.

### Added: stored guest sign-in in the Keychain (PR #215)
- `/v1/vms/{id}/signin` (`PUT`/`GET`/`DELETE`/`POST`), `fluxctl signin set|status|clear|type` and MCP `vm_sign_in` keep a
  guest username and password in the host's login Keychain and type them into the VM's login screen (`password`, `username`
  or `username_tab` mode), so an agent never sees the password. Deleting the VM removes the item. Verified with a Debian 13
  tty1 login.

### Added: more named images, and qcow2 without qemu-img (PR #218)
- `ubuntu-26.04`, `fedora-44`, `centos-stream-10`, `almalinux-10`, `rocky-10` and `kali` (rolling), each booted and reached
  over ssh on `vz`. Builtin file names may use a `*` for versioned releases; BSD-style checksum lists are read; downloads send
  a User-Agent (cloud.centos.org refused requests without one).
- qcow2 v2/v3 is converted to raw natively (deflate or zstd clusters, zero clusters left as holes); qemu-img is only needed for
  backing files or encryption. Tarball images are extracted sparse (Kali's 25 GiB disk: 12 GB to 5.6 GB on disk).

### Added: `fluxctl mcp install` (PR #219)
- `fluxctl mcp install|uninstall|status` registers FluxVM's MCP server with Claude Code, Cursor, Claude Desktop, Codex, VS Code,
  Windsurf or Gemini CLI by editing that client's config (user-wide or `--project`), keeping other entries and Codex's TOML
  comments. Checked with `claude mcp list` (connected), `codex mcp list` and Cursor's agent.

### Added: guest self-control (PR #220)
- With `apple.self_control` (Linux guests), software inside the VM gets an MCP server at `http://127.0.0.1:7790/mcp` to
  snapshot, restore and restart that VM only (`self_info`, `self_snapshot_list`, `self_snapshot`, `self_snapshot_restore`,
  `self_snapshot_delete`, `self_restart`). The guest reaches it over vsock and the host names the VM, so no network, token or
  host port is involved. Verified on an M4 with a Debian 13 guest: a restore brought back a file's old content with the same boot
  id, and a restart gave a new one.

### Changed: website
- A Mac cloud page and illustration, a refreshed `/mac` page, an Open Graph image, and an apple.com-style home page (PRs #216
  and #217).

### Fixed: `secure_boot` on `vz`
- `secure_boot: true` was rejected for the `vz` backend by the scheduler's backend check ("secure_boot requires backend qemu"), so the
  Apple EFI Secure Boot support could not be used through the API. `vz` is now allowed (a TPM is still refused). Checked on an
  Apple M4: a Debian 13 cloud image boots with Secure Boot on (`SecureBoot=1`, `SetupMode=0` in the guest) and the node heartbeat
  reports `secure_boot` and `rosetta` host capabilities. `secure-boot-status` cannot read the store while the VM runs.

### Fixed: macOS 27 follow-ups after hardware testing (PR #200)
- Custom Virtio device id is now `0x3F` (PCI `1af4:107f`). As merged (`0xFF00`) the PCI device id fell outside the range Linux
  binds (`0x1040..0x107f`), so a guest saw the device but never attached a driver.
- `guest/virtio-flux/virtio_flux.c` builds on Linux 6.12 again (missing `virtio_config.h` include, `no_llseek`,
  `virtio_find_vqs` taking `struct virtqueue_info`, `virtio_set_drvdata`).
- `crates/fluxvm-apple/tests/vz27_source_contract.rs` was unformatted and failed `scripts/ci-fmt-check.sh`.

### Added: complete macOS 27 host path (PRs #198 and #199)
- **Custom Virtio host provider and guest bus**: `apple.custom_virtio: true` adds a vendor Virtio device. Queue 0 is a bounded
  versioned JSON control channel (`ping`, `echo`, `capabilities`, `stats`, `map-probe`); queue 1 is a bulk queue
  (`bulk_zero`/`fill`/`copy`/`crc32`). The guest driver is in `guest/virtio-flux` (`/dev/fluxvm`, `/dev/fluxvm-bulk`,
  `fluxvm_virtioctl`). Verified on an Apple M4 with a Debian 13 guest (after #200): `ping`, `echo`, `stats` and `capabilities`.
  **Bulk queue:** `fluxvm_virtioctl bulk-test` hung because the driver gave the device a kernel-stack request buffer; it now uses a heap buffer and all four bulk operations (fill, zero, copy, crc32; 1 B to 1 MiB) pass on a Debian 13 guest, with the guest checking the result and the CRC32 matching an independent computation. `bulk-test`, `bulk-zero-test`, `bulk-copy-test` and `bulk-crc-test` in `fluxvm_virtioctl` drive them (the ioctl gained an `op` field).
- **Shared vmnet broker** (`macos/vmnetd`, `fluxvm-vmnetd`): VMs that name the same network with `apple.vmnet.name` share it
  through a broker over XPC ([docs/VMNET_BROKER.md](docs/VMNET_BROKER.md)). Not verified: on the test host the ad-hoc signed
  broker (`com.apple.vm.networking`) was killed at launch (SIP on), so the two-runner test did not run. Without a broker a
  named shared vmnet VM fails with "vmnetd XPC connection failed".
- **Physical USB passthrough** through Accessory Access: runner control commands `usb-physical-list` and `usb-physical-attach`,
  with a `FluxVMUSBAccess` app that needs the `com.apple.developer.accessory-access.usb` entitlement. There is no REST route or
  `fluxctl` command. Not verified: the ad-hoc signed app was killed at launch and no USB device was attached to the test Mac.
- **`fluxvm-vz-runner host-capabilities`** and `fluxvm_apple::host_capabilities`: reports OS version, CPU and memory,
  nested virtualization, vmnet, custom Virtio, guest memory mapping, the USB API and bridgeable interfaces. Verified on the M4.
- **Apple placement in the fleet**: `fluxvm-agent node` heartbeats carry the host's `apple` capabilities, and `fluxvm-agent
  central` uses `apple_placement` for requests with backend `vz` (nodes without Apple capabilities are excluded for `vz`; a plain
  `vz` request prefers the tightest fit). Verified on loopback with one real M4 node plus two fake nodes registered by hand; a
  request with a named shared vmnet was placed on the only vmnet-capable node. Not verified: more than one real Mac. Central's `vz` filtering now has four unit tests (request parsing, nodes without Apple capabilities, feature requirements, the two-macOS-guest limit).
- **Capability decode fix**: the Rust decode of `maximumVmCPUs` and `usbPassthroughAPI` uses explicit serde renames; checked
  against the real M4 output.
- Unit tests on the M4: `fluxvm-apple` 49 (plus 1 `backend` integration test and 6 source-contract tests, which only grep Swift
  and C source), `fluxvm-agent` 55, `fluxvm-core` 79, `fluxvm-scheduler` 204; clippy on `fluxvm-apple` and `fluxvm-agent` is clean.
- Still not verified: the two-runner broker test, physical USB, more than one Mac, the custom Virtio zero/copy/crc32 operations.

### Added: a Mac section on the website, and an architecture guide
- A `/mac` page on the docs site: measured numbers (one Apple M4, macOS 27.2), what runs on a Mac, how it works, which Mac to
  choose (Apple's published specs, with FluxVM capacity guidance marked as estimates), what macOS 27 adds, and what is and is not
  verified.
- [docs/macos-architecture.md](docs/macos-architecture.md): the process model, control socket, vsock, guests, networking, storage,
  warm pool, sandboxes and fleet in detail, with a verified / not-verified table.

### Fixed: container sandboxes on `vz`
- `GET /v1/sandboxes/{id}/logs` returns the console tail one line per line (it was joined with ` | `), so
  `fluxctl sandbox run` and `sandbox logs` print the container's output as written. `sandbox run` sends init and agent
  lines to stderr.
- Container sandboxes and `apple.oci_warm_sizes` require at least 512 MiB, the `vz` minimum, and say so up front.
- The `oci-boot` workflow builds the boot artifacts again: USB_PCI for the warm pool's XHCI, `gen_init_cpio` compiled
  directly, and `musl-gcc` for zstd-sys.
- Faster container sandbox creation with a cached image: registry tokens, manifests fetched by digest and HTTP connections
  are reused across pulls (one registry round trip instead of four), and warm slots boot with
  `usb_storage.delay_use=0` so a claim no longer waits a second for the USB rootfs. Measured on Apple silicon: warm claim
  3.6 s to 1.3 s, cold start 2.6 s to 1.75 s.
- `scripts/vz-devices-live-test.sh` (with `scripts/nbd-test-server.py`) checks extra disks of every kind and controller,
  USB hot-plug, console ports and the Linux display size on hardware; it passes on a Debian 13 guest.
- A deleted `vz` VM's MAC address goes to the next new VM, so it gets the old DHCP lease back. The Mac keeps a lease
  per MAC for a day, and a fresh MAC per VM filled `/var/db/dhcpd_leases` (253 entries after a day of live tests).
- `scripts/vz-devices-live-test.sh` also checks `fluxctl port-connect` both ways over the daemon's websocket.
  `scripts/macos-live-test.sh` prints the daemon log, the guest console or the HTTP response when a check fails.

- A warm slot is never restored while a running VM holds the address it was built with. Slots are built one after another and the
  NAT frees a stopped guest's address, so two slots could end up with the same one; a restored guest keeps it, which gave two
  concurrent sandboxes one address. Each slot records its address in the `fluxvm.slot-ip` label, and a slot whose address is in use
  is skipped, so that create cold-boots.

### Changed: `vz` follow-ups
- `fluxctl disk detach` unplugs a hot-attached USB disk from the running guest at once.
- Warm-claimed container sandboxes are not hibernated until they restart (their root is on USB until then).
- `fluxctl ls` and `GET /v1/vms` leave out container warm-pool slots unless given `--all` / `?all=true` or a `fluxvm.oci-warm`
  selector.
- `apple.serial_log_max_mib` (default 16) sets the console log rotation size; `sandbox logs` reads the rotated file too.

### Added: `vz` developer conveniences
- **Named console ports**: `apple.console_ports` ([docs/macos.md](docs/macos.md#named-console-ports)) adds
  `VZVirtioConsolePortConfiguration` ports. A Linux guest sees `/dev/virtio-ports/<name>`, and the runner bridges each port to a
  unix socket. Connect with `fluxctl port-connect <vm> <name>` or the websocket `GET /v1/vms/{id}/ports/{name}`.
- **Linux display size**: Linux guests now use `display_width` and `display_height` for their scanout instead of a fixed
  1280x800. The defaults are the same as for macOS guests (2560x1600).
- **Serial log rotation**: the runner moves `console.log` to `console.log.1` past 16 MiB, keeping one old file.

### Added: `vz` storage options
- **`apple.extra_disks`** ([docs/macos.md](docs/macos.md#extra-disks)) takes `kind` (`image`, `block` for a host device through
  `VZDiskBlockDeviceStorageDeviceAttachment`, `nbd` for an NBD export through `VZNetworkBlockDeviceStorageDeviceAttachment`),
  `caching` (`automatic`, `cached`, `uncached`), `sync` (`full`, `fsync`, `none`), `controller` (`virtio`, `nvme`, `usb`) and a
  `name`. Combinations a kind cannot use are refused at create time.
- **`fluxctl disk` / `/v1/vms/{id}/disks` work on `vz` VMs**: `ls`, `attach` (`--size-gib` makes a sparse image; `--path`,
  `--url`, `--kind`, `--read-only`, `--caching`, `--sync`, `--controller`) and `detach`. Changes apply at the next start, and a USB
  image disk is also hot-attached to a running guest.

### Added: warm pool for container sandboxes
- **`apple.oci_warm_slots`** and **`apple.oci_warm_sizes`** ([docs/oci-sandboxes.md](docs/oci-sandboxes.md#warm-pool)) keep
  pre-booted container VMs per size. Their init waits in the new `wait` mode with its DHCP lease. A matching sandbox gets its
  rootfs hot-attached over USB (macOS 15) and its volumes swapped in with the new runner `share-set` command. The claim goes over
  vsock, and init continues as on a cold boot. Any failure cold-boots instead.
- `GET /v1/sandboxes/density` adds `oci_warm_slots_configured`, `oci_warm_slots_ready`, `oci_warm_slots_booting`,
  `oci_warm_resident_mib`, `oci_warm_hits`, `oci_warm_misses` and `oci_warm_last_claim_ms`.
- The OCI kernel fragment enables XHCI and USB mass storage. `scripts/oci-live-test.sh` checks a warm claim on macOS 15.

### Added: x86-64 container images under Rosetta
- **`oci.platform: "linux/amd64"`** ([docs/oci-sandboxes.md](docs/oci-sandboxes.md#x86-64-images-rosetta)) pulls the amd64
  variant and runs it under Rosetta for Linux. The VM gets the Rosetta share, and init registers it with `binfmt_misc` (flags `F`
  and `C`) before the container starts; the kernel now has `CONFIG_BINFMT_MISC`. Without Rosetta, create fails with the
  `softwareupdate --install-rosetta` hint. Cached rootfs entries record their `architecture`.
- Available as `fluxctl sandbox run --platform`, `fluxctl oci pull --platform`, `POST /v1/oci/images` `platform`, a stack
  service's `platform` (also imported from compose), and MCP `oci_platform`.

### Added: private networks between `vz` guests
- **`apple.networks`** ([docs/macos.md](docs/macos.md#private-networks-between-guests)) adds a network card per private network
  (`VZFileHandleNetworkDeviceAttachment`), backed by a new `fluxvm-vz-switch` process per network. It forwards by registered MAC,
  drops spoofed source MACs and unknown unicast, and exits when idle. Each network gets a `10.89.N.0/24`; addresses and MACs are
  assigned at create time under one lock and kept in the VM record. A network belongs to one tenant.
- **Container sandboxes**: `oci.networks` and `oci.hosts`. Init configures the card by MAC without DHCP, and works with `offline`.
  **Full VMs** get a systemd-networkd unit and a `fluxvm-vznet.service` fallback through cloud-init.
- **Stacks**: `network = "private"` puts every service on `stack-<name>` with fixed addresses and direct `/etc/hosts` names, with no
  gateway relay and no unique-port rule.
- `fluxctl vznet ls` and `GET /v1/vznets`. The macOS package and Homebrew formula install `fluxvm-vz-switch`, and
  `scripts/oci-live-test.sh` checks two sandboxes on one network.

### Added: container sandboxes on a Mac, one VM per container
- **OCI images as sandboxes on `vz`** ([docs/oci-sandboxes.md](docs/oci-sandboxes.md)): `POST /v1/sandboxes` with
  `"oci": {"image", "command"?, "entrypoint"?, "env"?, "workdir"?, "user"?, "read_only_root"?, "exit_policy"?}` boots the image
  in its own lightweight VM. Virtualization.framework direct kernel boot (`VZLinuxBootLoader`) starts a small kernel and initramfs,
  and the new `fluxvm-oci-init` (PID 1) mounts the image read-only, runs DHCP, starts the guest agent and runs the entrypoint as
  65534 with `no_new_privs`. There is no SSH: exec and files go through the agent only. `offline`, `allow_hosts`, `profile` and
  `ttl_seconds` apply.
- **Pull and rootfs cache**: a pure-Rust registry client (`linux/arm64`, digest-verified blobs, anonymous tokens or
  `[[apple.oci_registry_credentials]]`). A network-less builder VM unpacks the layers (whiteouts, owners, xattrs, diff_id checks)
  into `state_dir/oci/rootfs/<digest>.ext4` once per digest. Each sandbox gets an APFS clone of it.
  `fluxctl oci pull | ls | rm | prune` and `/v1/oci/images`, `/v1/oci/prune` manage the cache.
- **`fluxctl sandbox run IMAGE [--rm] -- CMD`** prints the container's console and exits with its exit code.
  `fluxctl sandbox logs ID` and `GET /v1/sandboxes/{id}/logs` return the console tail with `exit_code` and `init_error`.
- **MCP**: `sandbox_create` takes `oci_image`, `oci_command` and `oci_env`; the new read-only `sandbox_logs` tool returns the
  exit code.
- **Exec with argv**: `POST /v1/sandboxes/{id}/process` takes `{"process": {"argv", "env"?, "cwd"?}}`, which the agent runs
  without a shell (distroless images). `AgentRequest::Exec.process` is optional, so older agents and clients are unaffected.
- **Runner**: `kernel`, `initrd` and `kernel_args` boot Linux guests directly on `vz`. New options are a read-only root disk
  (`apple.root_read_only`) and virtiofs shares with fixed tags (`apple.tagged_shares`).
- **Boot artifacts**: `scripts/build-oci-boot.sh` (Linux arm64) and the `oci-boot` CI workflow build `oci-kernel` and
  `oci-initrd` from `guest/oci-vz.config.fragment`, using checksummed kernel and e2fsprogs sources. New config keys:
  `apple.oci_kernel`, `oci_initrd`, `oci_cmdline` and `oci_builder_memory_mib`.
- `scripts/oci-live-test.sh` is the hardware test; it passes on an Apple M4 (exit codes, exec, offline and allow-listed network, a private
  network between sandboxes, `linux/amd64` under Rosetta, a warm-pool claim).

### Added: running services in container sandboxes
- **Published ports**: `oci.ports` (`HOST:CONTAINER`; `fluxctl sandbox run -p`, MCP `oci_ports`) become runner forwards on the
  Mac's `127.0.0.1`. Init prints `VELORA-IP <address>` after its DHCP lease so the runner can reach the container.
  `oci.expose` relays ports to other guests at the NAT gateway, and `oci.gateway_hosts` names the gateway in the container's
  `/etc/hosts`.
- **Named volumes** for container sandboxes (`volumes`, `fluxctl sandbox run -v NAME:/path[:ro]`): virtiofs shares tagged
  `fluxvm-vol<N>` that init mounts before switching into the image's root. Containers may mount them anywhere except the paths
  init manages.
- **Restart policy and health checks**: `oci.restart` (`no` | `on-failure` | `always`), `oci.max_restarts` and `oci.healthcheck`.
  Init restarts with 1-60 s backoff and stops an unhealthy process when a policy is set. `/logs` reports `restarts` and `health`
  (`FLUXVM-RESTART`, `FLUXVM-HEALTH` markers). `fluxctl sandbox run --restart --max-restarts --health-cmd --health-interval`.
- **Registry passwords from the macOS Keychain**: `keychain_service` in `[[apple.oci_registry_credentials]]` reads the password
  with `security find-generic-password` at pull time instead of storing it in the config.
- **Container services in stacks** ([docs/macos-stacks.md](docs/macos-stacks.md#container-services)): `container = "IMAGE"` with
  `command`, `entrypoint`, `env`, `restart`, named `volumes`, and `ready` as the health check that `up` waits for. They can be
  mixed with VM services. **`fluxctl import-compose`** converts a `docker-compose.yml` and lists what it could not carry over.
- Fixed: OCI rootfs build locks are keyed by rootfs path, so `prune` in one state dir no longer skips blob cleanup while another
  state dir is building.

### Added: secrets, fleet placement for stacks, a dashboard, and a LaunchAgent
- **Write-only secrets** ([docs/oci-sandboxes.md](docs/oci-sandboxes.md#security-defaults)): `oci.secret_env` (`{"NAME": "value"}`)
  reaches the container's process environment through a 0600 `secrets.json` on the read-only meta share. It is never stored in the
  VM record or returned by the API (`env` and the agent token still are). `fluxctl sandbox run --secret-env NAME` reads the value
  from its own environment.
- **`secret_env` in stacks** ([docs/macos-stacks.md](docs/macos-stacks.md#secrets)): names whose values `up` takes from its
  environment. Container services get them as above; VM services get `~/.config/fluxvm/secrets.env` (0600) over SSH, which
  `after_up` sources. Only the names are part of the spec hash.
- **Stacks on a fleet** ([docs/macos-stacks.md](docs/macos-stacks.md#running-a-stack-on-a-fleet)): `fluxctl up | down | ps --fleet URL`
  puts the whole stack on one `fluxvm-agent central` node: where it already runs (also a drained node), else `--node` /
  `placement.node`, else the healthy, undrained node with the `placement.labels` / `--node-selector` labels and the most free
  capacity for the stack's total size.
- **Dashboard** ([docs/operations.md](docs/operations.md)): `GET /console` now lists VMs and container sandboxes grouped by stack,
  with start/stop/restart/delete, console and container logs, health and memory pressure. The static page is served without auth
  under a strict CSP and asks for the API token, which it keeps in session storage. `fluxctl dashboard` opens it.
- **`fluxctl service install | uninstall | status`** ([deploy/launchd-notes.md](deploy/launchd-notes.md)): writes and loads the
  `dev.zyvor.fluxvm` LaunchAgent that runs `fluxctl serve` in the user's login session.
- **API token from the macOS Keychain**: `fluxctl context add NAME --server URL --token-keychain SERVICE` reads the token with
  `security find-generic-password` (account = context name) instead of storing it in `contexts.json`.

### Added: Mac Studio options, macOS guests through the API, and many small agent VMs per Mac
- **Mac Studio options on `vz`** ([docs/macos.md](docs/macos.md)): up to eight displays, Linux clipboard (SPICE), bridged networking
  (`apple.bridge_interface`, needs the networking entitlement), vmnet networks on macOS 26+ (`apple.vmnet`: shared or host-only,
  subnet, a DHCP reservation, port forwards), custom virtio devices on macOS 27, an ASIF disk overlay that snapshots with the VM,
  macOS guest provisioning, balloon control and USB mass-storage attach. `apple_placement::pick` scores hosts (macOS guests: two per Mac); the fleet registry now calls it for `vz` requests (see above).
- **macOS guests through the API**: `apple.install` installs from an IPSW into a new disk, then boots; `apple.firstboot` puts SSH keys
  in place and turns on Remote Login on first boot. Examples in `examples/macos-install.json` and `macos-clone.json`.
- **Agent density** ([docs/agent-density.md](docs/agent-density.md)): sandbox `profile` (`tiny` 1/512, `small` 1/1024, `standard`);
  pressure admission on macOS (`vm_stat` and `kern.memorystatus_vm_pressure_level`, new `policy.deny_host_pressure_level`);
  AutoPause and idle reclaim cover `vz` sandboxes (labelled `fluxvm.sandbox`); `sandbox.hibernate_idle_secs` saves an idle `vz`
  sandbox's memory and stops it, and the next request restores it; `POST /v1/sandboxes/warm`, `GET /v1/sandboxes/density`,
  `fluxctl sandbox warm | density`.
- **Guest agent on `vz`** ([docs/vsock-agent.md](docs/vsock-agent.md), [docs/vsock-proxy.md](docs/vsock-proxy.md)): sandboxes with the
  agent (the `agent-micro` image, or `agent.enabled`) run commands and move files over vsock through the runner, falling back to SSH;
  the token travels by cloud-init. The runner's relays now close and release their connections when done (they used to stay open
  for the VM's life).
- **`agent-micro` image** ([docs/agent-micro.md](docs/agent-micro.md)): `scripts/build-agent-micro.sh` and
  `build-and-publish-agent-micro.sh`; registered as a catalog entry; sandbox create takes `image`.
- **Ballooning under pressure** ([docs/ballooning.md](docs/ballooning.md)): idle reclaim starts after 60 s while the host is at warn
  or critical.
- **Fleet** ([docs/kairon-mac-scheduling.md](docs/kairon-mac-scheduling.md), [docs/topology.md](docs/topology.md)): `fluxvm-agent node`
  reports the density report; central placement skips nodes at critical pressure and prefers calm ones.
- **Metrics**: `fluxvm_host_memory_pressure_level`, `fluxvm_host_mem_available_mib`, `fluxvm_sandbox_warm_hits_total` /
  `_misses_total`, `fluxvm_sandbox_balloons_inflated`, `fluxvm_vz_agent_calls_total`, `fluxvm_vz_agent_ssh_fallbacks_total`.
- Scripts: `scripts/density-smoke.sh`, `scripts/e2e-smoke.sh`; guides: [docs/integration.md](docs/integration.md),
  [deploy/launchd-notes.md](deploy/launchd-notes.md), [deploy/kairon-node-mac.md](deploy/kairon-node-mac.md).
- Verified on an Apple M4 since: building and booting `agent-micro` (`scripts/e2e-smoke.sh` with the guest agent answering over vsock),
  USB disk hot-attach (`scripts/vz-devices-live-test.sh`), and cloning a prepared macOS guest. Not verified: bridged networking, vmnet,
  macOS guest install and provisioning through the API, physical USB passthrough, a multi-Mac fleet.

### Added: macOS guest clones, VMPal-parity options, and MCP VM lifecycle tools
- **Clone prepared macOS guests** ([docs/macos.md](docs/macos.md#macos-guests)): `POST /v1/vms` with `backend: "vz"`,
  `apple: {guest_os: "macos"}` and `image` = a template's `disk.raw` clones the disk (APFS `cp -c`) and takes `hardware.bin` and
  `auxiliary.bin` from beside it; every clone gets its own machine identifier. The runner reads the guest's address from the Mac's
  DHCP lease file (`/var/db/dhcpd_leases`), since macOS guests have no systemd. Verified by hand on an Apple M4 (macOS 27.2 host,
  macOS 27.0.1 guest). `scripts/macos-guest-live-test.sh` clones a template through the API and checks the address and SSH login.
  If key login is refused on a fresh clone, FileVault is on in the template; turn it off there first (see the macOS guests section).
- **Display, audio, sharing and USB options** on `apple`: `display_width`, `display_height`, `display_ppi`, `audio_output` (on by
  default), `microphone` (off), macOS-guest shared folders under `/Volumes/My Shared Files`, and for Linux guests `rosetta` and
  `nested_virtualization` (macOS 15, M3 or later); `usb_controller` adds an XHCI controller (macOS 15+).
- **MCP VM lifecycle tools** ([docs/mcp.md](docs/mcp.md)): with `--allow-write`, `vm_create` (optional `ready_exec`), `vm_clone`,
  `vm_exec`, `vm_snapshot`, `vm_snapshot_restore`, `vm_snapshot_delete` and `vm_delete`; `vm_snapshot_list` is always offered.
  `vm_exec` reaches `vz` guests over the Apple SSH transport.

### Added: native macOS support (Apple silicon)
- **`vz` backend** (`crates/fluxvm-apple`): runs ARM64 Linux guests on Apple's Virtualization.framework through a signed
  Swift helper (`fluxvm-vz-runner`) supervised over a unix control socket. REST lifecycle (create, start, stop, pause,
  resume, delete) works through the existing API; `backend: "auto"` resolves to `vz` on macOS. See [docs/macos.md](docs/macos.md).
- The daemon, REST API, scheduler and `fluxctl` now **build and test on macOS**: the few Linux-only syscalls (`setns`, the `bpf`
  syscall, `CLOCK_BOOTTIME`) are cfg-gated with `Unsupported` stubs; no behaviour change on Linux.
- macOS defaults for the state and run directories, a `cp -c` raw-disk clone, and a `hdiutil` NoCloud seed builder.
- `scripts/macos-live-test.sh`: boots a real VM through the API and exercises the lifecycle (**PASS** on an Apple M4).
- Verified on macOS: core 70, scheduler 171, api 56, network, storage 17, guest-protocol 14 unit tests when the backend landed;
  `fluxvm-apple` had 16 (it has 49 unit tests, 1 integration test and 6 source-contract tests by 0.4.0). Not verified at the time: macOS guests (cloned and reached over SSH later, see below), Linux-only crates.
- **Developer features on the `vz` backend** (each verified live on an Apple M4, see `scripts/macos-live-test.sh`): TCP port forwards
  (including `guests: true` on the NAT gateway), virtiofs shared folders, named images (`debian-13`, `debian-12`, `ubuntu-24.04`,
  downloaded, checksum-verified and cached offline-tolerantly), snapshots with restore (memory and disk, about 0.7 s to save and 1.4 s to
  SSH after restore), and `network.mode = "none"`, which now really attaches no network card.
- **`fluxctl run`** (a throwaway VM and a shell, warm-started in 2 to 3 s), **`fluxctl ssh`**, and **`fluxctl up | down | ps`** for
  multi-VM stacks described in a `fluxvm.toml` ([docs/macos-stacks.md](docs/macos-stacks.md)).
- **Agent sandboxes on a Mac** ([docs/macos-sandboxes.md](docs/macos-sandboxes.md)): the sandbox API and MCP tools over SSH; a warm pool
  (`sandbox.warm_slots`) that follows the base image; `offline` sandboxes reached over vsock; `allow_hosts` for allow-listed HTTP(S)
  egress through a host proxy; speculate and changesets.
- **Packaging:** `scripts/package-macos.sh`, a release workflow and a Homebrew formula template (no tap is published).
- Docs: `docs/macos-cluster.md` (FluxVM on a Mac mini, Mac Studio, MacBook Pro and a Mac cluster for private inference),
  README cards and a Mac section on the website home page.

### Changed
- **Native eBPF is the primary dataplane.** Omitted dataplane configuration now
  selects `mode = "ebpf"`, `required = true`. A failed attachment on a host-visible
  VM interface fails creation/start instead of falling back to nftables. Existing
  explicit `legacy`, `cilium`, or lab `required = false` selections remain honored.
  This changes upgrades with omitted mode: install BPF objects and run host
  preflight first, or set `mode = "legacy"` explicitly. Default policy remains
  allow-all; use the production profile for deny-by-default. See
  [primary-ebpf.md](docs/primary-ebpf.md).

### Added: crash safety, fork, density, vhost-net (2026-10-08)

Everything in this block is implemented and type-checked and passes unit tests.
**None of it has been run end to end on real VMs yet.** No performance figure is
claimed.

Crash safety ([docs/crash-recovery.md](docs/crash-recovery.md))
- **Durable writes.** `fluxvm_storage::write_durable` (write temp, fsync, rename,
  fsync the directory) now backs `vms.json`, the quota ledger, journal intents and
  idempotency records.
- **Operation journal.** `<state_dir>/journal/` records create, snapshot, fork and
  restore intents (and the existing delete intent) before any resource is
  allocated. `OpGuard` marks an intent abandoned if the operation is dropped or
  fails; owner liveness uses pid plus `/proc` start time.
- **Recovery on start.** `reconcile()` rolls back intents of dead owners
  (`replay_pending_ops`, at most 5 attempts) and sweeps orphaned workspaces (1 h
  grace) and, only with `FLUXVM_ORPHAN_NET_SWEEP=1`, network namespaces and taps
  (120 s grace; off by default because the names are host-wide), validating every
  name against FluxVM's own scheme and the VM id first.
- **`Idempotency-Key`** on `POST /v1/vms`, `DELETE /v1/vms/{id}`, `POST
  /v1/vms/{id}/snapshot` and `/fork`: durable 24 h replay with `Idempotent-Replayed:
  true`; 422 for a changed body, 409 while the first request runs, 400 for a bad key.
- **`scripts/test-crash-recovery.sh`**: SIGKILLs the daemon mid create, delete,
  snapshot and fork and checks convergence. Run it only on hosts you control; an
  earlier version deleted every `eph-<8hex>` namespace on the host.
- Known gaps: IPAM lease not released by the orphan sweep, QEMU internal savevm not
  rolled back, extra-NIC and user-named taps and jailer trees not journaled, delete
  intent omits nbd and Ceph.

Fork and restore ([docs/fork-and-restore.md](docs/fork-and-restore.md))
- **`MAP_PRIVATE` snapshot restore** on the in-tree KVM engine, with an eager-copy
  fallback (`FLUXVM_KVM_EAGER_RESTORE=1`, `FLUXVM_KVM_LOCK_MEM=1`,
  `FLUXVM_HUGEPAGES=1`, size mismatch, mmap error).
- **Child identity reset.** Fork children get their own hostname, machine-id and
  entropy through the new `AgentRequest::ResetIdentity`. Best effort; open connections
  are not reset.
- **`?ready=exec`** (or `?wait_first_command=true`) on create, fork and pool claim
  returns `first_command_ms` and `phases`.
- Fork is journaled and all-or-nothing.
- Scripts: `bench-fork.sh` (ready time, PSS, disk per child), `bench-first-command.sh`.

Networking ([docs/native-io-performance.md](docs/native-io-performance.md))
- **vhost-net bring-up** in the kernel's order: owner, features, mem table, rings,
  IRQ relay, backend. Previously the backend was bound before the rings were
  programmed and no interrupt reached the guest.
- `net_datapath` in the hypervisor Metrics, `FLUXVM_VHOST_NET=0` toggle, opt-in
  **multiqueue** (`--net-queue-pairs`, `FLUXVM_NET_QUEUE_PAIRS`, up to 4), re-bind
  after snapshot restore.
- `scripts/bench-kvm-vhost.sh`. Result tables are empty until measured.

Memory density ([docs/ROADMAP-DENSITY.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/ROADMAP-DENSITY.md))
- Balloon control `GET|POST /v1/vms/{id}/balloon`, per-VM PSS report `GET
  /v1/vms/{id}/memory`, idle reclaim (`[sandbox] idle_balloon_secs`,
  `idle_balloon_percent`), pressure-aware admission (`[policy]
  min_host_mem_available_mib`, `max_host_mem_psi_some_avg10`,
  `max_host_mem_psi_full_avg10`, `pressure_defer_secs`; all off by default).
- `scripts/bench-density-count.sh` (consumes host memory; needs `FLUXVM_BENCH_CONFIRM=1`).

Sandboxes
- **Speculative execution**: `POST /v1/sandboxes/{id}/speculate` and changesets
  (list, get, approve, reject, apply) with `fluxctl sandbox` commands. Apply only
  writes files, only after approval, and only if the real files still match.
- **Guest exec policy** (Landlock + seccomp) with enforcement reported back.
- **Per-sandbox credential grants** at `/v1/sandboxes/{id}/grants`: in memory, not
  persisted, injected by the egress proxy.

### Changed (2026-10-08)
- **The guest agent fails closed** when it has no token file and refuses every
  request. Set `FLUXVM_AGENT_ALLOW_INSECURE=1` in the guest to run unauthenticated.

### Added
- **Eject install media.** `POST /v1/vms/{id}/cdroms/{name}/eject` (admin) removes a CD-ROM's medium,
  live over QMP when the QEMU VM is running, and records the drive as empty (`path: ""`). Later starts and
  migration receivers create a bare `ide-cd` device, so the guest's device layout stays the same. Ejecting is
  idempotent, and live migration now rejects only CD-ROMs that still hold media, so an installed Windows VM
  can migrate after ejecting its ISO. See [api.md](docs/api.md).
- **Backups on every engine.** `POST /v1/vms/{id}/backup` and `restore-backup` work for Cloud Hypervisor,
  Firecracker and flux-vm VMs that are stopped, and for `storage: shared` disk files. A running VM still needs
  QEMU on default storage (internal snapshot); others get "stop the VM first". A restore converts back to the
  disk's own format (raw for everything but QEMU on default storage) instead of always writing qcow2.
- **Live size after hotplug.** A CPU or memory hot-add records `fluxvm.dev/live-vcpus` /
  `fluxvm.dev/live-memory-mib` and `fluxvm.dev/hotplugged` on the VM (cleared on the next start). Hot-added
  VMs are refused as migration sources until restarted.
- **Adoptable migration receivers.** `POST /v1/migration/receivers` takes the source VM's `record` and
  launches the receiver from that record's own device model (network, seed, vsock, firmware), with its own
  workspace, tap/netns and CID, so it works host-to-host or on one node. `POST
  /v1/migration/receivers/{id}/adopt` turns it into a running VM once the incoming side finishes, and
  `POST /v1/vms/{id}/migration/finish` removes the paused source. See `docs/runtime-boundary.md`.
- **`storage: shared`.** A raw file or block device on shared storage used in place, never deleted,
  guarded by `<disk>.fluxvm-lock` so two VMs cannot run on it at once. `POST /v1/vms?shared_takeover=true`
  breaks the lock after fencing the previous node (HA re-create).
- **Read-only serial for every backend.** `GET /v1/vms/{id}/serial` on Cloud Hypervisor, Firecracker and
  flux-vm streams `console.log` (last 64 KiB, then follow); QEMU keeps the interactive socket.
- **MCP server for AI agents.** `fluxctl mcp serve` speaks the Model Context Protocol over stdio, so
  Hermes Agent and other MCP clients can list and inspect VMs, host readiness, VM-edge network data
  and console logs through the REST API. `--allow-write` adds `vm_power` and `vm_capture`; without it
  they are neither listed nor callable. No new dependencies. See `docs/mcp.md`.
- **GPUs for sandboxes.** `gpus: N` on `POST /v1/sandboxes` passes N free VFIO-bound GPUs through to a
  QEMU-backed sandbox. FluxVM picks them under a lock (NUMA-aware, deterministic), so two callers are never given the
  same GPU; a shortage is a 503. Refused with `confidential`, `procbox`, or a non-QEMU template. The Python, Go and
  TypeScript SDKs take `gpus`. See `docs/sandbox-gpus.md`.
- **Kairon VM edge, enforced (dataplane schema 12).** The edge spec Kairon posts to
  `POST /v1/vms/{id}/network/edge` is now loaded into the VM's TC program instead of only being stored:
  anti-spoof (`spoof_mac` / `spoof_ip`), learn-IP from guest ARP and IPv6 neighbor advertisements,
  DNS query-name and TLS SNI allow lists (`dns_deny` / `sni_deny`, exact or `*.suffix`), and an egress
  token bucket. Ingress bandwidth and packet rate use a `tbf` qdisc and a `matchall` police on the
  host interface. Netns VMs get a routed mode that skips MAC and ARP checks behind the namespace
  router. `drops` reads the datapath's per-reason counters, `learned-ip` reads the learned address
  (falling back to the DHCP lease), and conntrack export dumps the live table and returns an empty
  snapshot instead of 400 when there is nothing to export. The spec and a pending conntrack restore
  are persisted under `<state_dir>/network-edge/` and reapplied on every attach, so they survive
  FluxVM and VM restarts. New drop-reason codes 13-16. `scripts/test-vm-edge-verdict.py` checks the
  verdicts against the real object in CI. See `docs/vm-edge-contract.md`.
- **VM-edge packet capture.** `POST /v1/vms/{id}/network/capture` now runs a bounded `tcpdump`
  (1-30 s, 20,000 packets, 1,600-byte snaplen, optional filter) on the VM's dataplane interface inside
  its network namespace. `GET .../network/capture` lists sessions with `state`
  (`running`/`done`/`failed`/`interrupted`) and packet counts; `GET .../network/capture/{token}`
  downloads the pcap (409 while running). One capture per VM at a time; the newest 16 are kept.
  Needs `tcpdump` on the host; the AppArmor profiles now allow it, `nsenter` and `network packet raw`.

### Fixed
- **A NIC hot-added to a netns VM broke its next start.** The NIC was recorded in `network.extra`, which a
  `netns: true` VM couldn't relaunch with, so the next start or snapshot restore failed. Extra NICs on a netns
  QEMU VM are now host-bridge taps handed to QEMU as inherited file descriptors (QMP `getfd` at hot-add,
  `-netdev tap,fd=` on every launch), so they also work at create. Other engines refuse netns + extra NICs at
  create.
- **Migrating after unplugging the last extra NIC failed** (receiver exited, "Broken pipe"): a VM launched
  with extra NICs has its primary NIC on `hotplug-pcie-0`, which a receiver built from the NIC-less record
  doesn't. Removing the last extra NIC now sets `fluxvm.dev/hotplugged`, so migration is refused until a restart.
- **Descriptor hot-add right after create failed** with "connecting to QMP socket: No such file or directory":
  the fd-passing QMP session now waits for QEMU's socket like every other QMP call.
- **Relaunch after unplugging a middle NIC failed** with "extra NIC N is missing a bridge": the free slot an
  unplug leaves (to keep later NICs on their PCIe ports) is now carried through instead of rejected.
- **AppArmor profile blocked the eBPF dataplane.** The `fluxvm` and `fluxctl` profiles did not allow
  `bpftool` (or the `uname`/`basename` its Ubuntu wrapper runs), `/sys/fs/bpf` or the `bpf` /
  `perfmon` capabilities, so on an AppArmor host no VM could attach to the eBPF dataplane. Reinstall
  and reload `deploy/apparmor/fluxvm`.
- **`--locked` builds failed** because `Cargo.lock` was stale against the guestkit dependency.
- **Multi-vCPU KVM snapshot-restore clock desync.** `apply_vcpu` was missing
  the `KVM_KVMCLOCK_CTRL` ioctl on restore (Firecracker's own restore order
  does call it), so a 2+ vCPU FLUXKVM1 restore could resume with sibling
  vCPUs' kvmclock bookkeeping disagreeing. Fixed and verified 30/30 clean
  restores at 2 vCPUs (was 24/25 unfixed) — closed the `native-kvm` hosted-CI
  flake this exposed.
- **Guest virtio-net had no RX path.** The device could send but not deliver
  inbound frames to the guest; added the bounds-checked descriptor-chain
  walk and used-ring publish so DHCP/ping/TCP now work end to end
  (`scripts/test-kvm-net.sh`). Also fixed a byte-swapped tap address
  (`Tap::open` used `from_be_bytes` instead of `from_ne_bytes`).
- **Two sources of `native-kvm` CI log-capture corruption.** A leftover
  per-exit diagnostic `eprintln!` in `vm.rs` and a routine `[net]`/`[blk]`
  queue-notify diagnostic could interleave mid-line with guest serial output
  under hosted-runner load, dropping vCPUs from the topology smoke test's
  parsed output. Both removed/quieted.
- **`fluxvm-procbox`'s library `Policy::default()` was insecure** —
  `tcp_connect`/`tcp_bind` defaulted to `Any`, silently skipping all socket
  filtering for anyone constructing a bare `Policy` directly (the CLI and
  scheduler integration already defaulted to `Deny` and were unaffected).
  Now defaults to `Deny`/`Deny`.
- **Firecracker snapshot restore used a stale API field.** `/snapshot/load`
  had moved `uds_path` under `vsock_override: {uds_path}`; restoring a
  Firecracker sandbox with the agent enabled silently broke. Also cleans up
  a stale vsock socket file before rebinding.
- **Dependabot alerts.** `jsonwebtoken` 9→10.4.0 (medium, type confusion in
  algorithm handling — no call-site changes needed beyond enabling the
  `rust_crypto` backend feature); website's Docusaurus toolchain pulled
  vulnerable transitive `image-size`/`qs`/`serialize-javascript`/`uuid` —
  pinned via `npm` `overrides` to patched versions, `npm audit` now clean.
  The low-severity `lru` alert remains open: it's pinned by `ratatui 0.28.1`
  inside the separate `guestkit` repo (a path dependency), not fixable from
  this repo until `guestkit` bumps `ratatui` to a line that drops `lru`.

### Added
- **Full guest CPUID topology, AMD included.** Leaves 1/4/0xB/0x1F plus AMD
  `0x8000_0008`/`0x8000_001E`; a real bug was found and fixed where AMD's
  `TopologyExtensions` CPUID feature bit was never set, so an AMD guest
  kernel would never even read the extended topology leaf. Validated with
  spoofed `AuthenticAMD` vendor strings booting real Linux guests on the
  (Intel) lab host at 1/2/4 vCPUs, since no AMD hardware is available.
- **FLUXKVM1 v5 full-fidelity snapshots**, superseding the v4 line below:
  XSAVE, XCRS, MSRs, LAPIC state, vCPU events, and debugregs per vCPU, plus
  clock, IRQCHIP, and PIT state per VM. Backward-compatible with older
  snapshot versions on load.
- **Real, guest-visible CPU hotplug.** `HotplugCpu` previously only
  validated a request and returned a fake success message. Every vCPU up to
  `max_cpus` is now pre-created parked at boot (correct final-topology
  CPUID, present in the MP table); a `maxcpus=<cpus>` kernel argument caps
  auto-onlining, and the guest brings the rest online itself via the
  standard `echo 1 > /sys/devices/system/cpu/cpuN/online` path. Verified
  live, 2→4 vCPUs, 5/5 clean runs (`scripts/test-kvm-hotplug.sh`).
- **VM sandbox dry-run beyond flux-vm.** `POST /v1/sandboxes/{id}/dry-run`
  and `POST /v1/vms/{id}/restore` now also work on QEMU and Firecracker
  sandboxes (stop + relaunch from the snapshot, since their snapshots are
  self-contained), not just the in-tree flux-vm engine. Cloud Hypervisor
  sandboxes don't exist as a create path, so there was nothing to extend
  there.
- **Egress proxy: HTTP/2 interception**, a response body cap, and a
  transparent (non-explicit-proxy) redirect mode.
- **`fluxvm-procbox` isolation and observability.** Namespace isolation that
  no longer requires a user namespace in root mode, per-sandbox uid drop,
  seccomp socket-arg denial, and a `learn` observation-sidecar mode that can
  merge multiple runs.
- **CI:** dedicated workflows exercising native KVM, agent-sandbox,
  `fluxvm-procbox`, and the Python/Go SDKs end to end.

### Changed
- **README and social preview images redesigned** in an Apple.com-style
  blue/white/orange-accent system (light + dark hero, OG cards).

### Added
- **Native KVM hardening.** Preflight of a KVM snapshot before stopping the
  running guest, no silent cold-boot fallback when a native memory restore
  fails, staged atomic snapshot writes (a tag must be deleted before reuse),
  and VHD-footer images rejected as raw sectors.
- **Multi-vCPU in-tree KVM.** 2/4/8-vCPU guests boot (guest CPUID topology,
  `KVM_SET_IDENTITY_MAP_ADDR`), virtio queues are serviced by an
  ioeventfd-fed worker, APs join the pause barrier, and snapshots carry every
  vCPU's registers and MP state (FLUXKVM1 v4).
- **Golden native-agent template.** Static musl guest agent
  (`scripts/build-guest-agent-static.sh`), a Cloud-init image builder with a
  baked systemd-networkd config, and `scripts/setup-native-agent-template.sh`
  to register the `native-agent` vm-template.
- **Agent-sandbox tooling.** HTTP method/host/path egress ACL
  (`egress_http_rules`) with opt-in HTTPS interception
  (`egress_tls_intercept`); sandbox file change-set
  (`POST /v1/sandboxes/{id}/baseline`, `/changes`); rootless `fluxvm-procbox`
  (Landlock + seccomp, TOML profiles, ptrace `learn`) also selectable as a
  sandbox kind with a real-discard `dry-run`; stdlib-only Python and Go SDKs
  (`python/`, `go/`); confidential auto/required detection
  (`GET /v1/host/confidential`).

### Changed
- **Docs: README is now a landing page.** The detailed sections moved verbatim to `docs/`
  (`getting-started`, `architecture`, `proof-and-status`, `vs-libvirt`, `faq`, `kubernetes-operator`,
  `ecosystem`, `index`); every old README anchor still resolves, and `scripts/check-doc-links.py` checks
  relative links and anchors across the docs.
- **QEMU serial is a UNIX socket.** `-serial stdio` became
  `-chardev socket,...,logfile=console.log,logappend=on`, so `/logs` output is
  unchanged; VMs started before upgrading need a restart for `fluxctl serial`.
- **Docs: `NEXT-FEATURES` ranked set marked complete.** Intro, post-GA closes
  (#104 NBD, Keep concurrency, #106 remote seccomp, #108 AppArmor build-image,
  #111 H4), cleared live-evidence archive vs still-open honesty (H2 virtio-win,
  optional `mode=remote` live smoke, CH-preferred virtio-fs depth). No Set 20
  placeholders.
- **Secure Containers live lab gates.** Provision helper
  (`scripts/provision-secure-containers-lab.sh`), evidence runner
  (`scripts/evidence-sc-live-matrix.sh`), and e2e legs for userns-load /
  seccomp-NOTIFY / SELinux-mountLabel. Lab evidence on 192.0.2.30:
  ctr + TTY + namespaces + userns-load + CNI churn PASS; seccomp NOTIFY
  deny PASS (`docs/benchmarks/evidence/sc-live-remaining-*.txt`); SELinux
  mountLabel fail-closed PASS (guest `is_selinux_enabled` false at check);
  CLONE_NEWUSER live PASS via ctr (cross-VM inode distinctness not required).
  Non-goals (remote policy RPC, FC live virtiofs, Kata-equivalence) recorded
  in evidence.
- **Secure Containers userns + mountLabel live fixes.** Guest agent:
  NEWNS before NEWUSER, skip `setgroups` after userns maps, chroot (not
  pivot_root) under userns on virtiofs. Shim: promote
  `io.zyvor.mountLabel` annotation to OCI `linux.mountLabel`. E2e scripts
  use `ctr --seccomp-profile` / annotations (containerd 2.x rejects
  `ctr run --config` with an image ref).
- **Docs: Secure Containers P0 status sync.** Set 4/5 handoff “remaining”
  lists, `deploy/containerd/README` hostPath note, `PRODUCT_OVERVIEW` direct
  datapath row, and `NEXT-FEATURES` intro now match GA multi-VMM / broker /
  CNI code closed in #87 (live e2e under load still open).
- **Secure Containers P0 code:** Cloud Hypervisor virtiofs shared-rootfs
  (`FLUXVM_CONTAINER_BACKEND=cloud-hypervisor`), Multus hybrid/direct secondaries
  (`FLUXVM_CONTAINER_CNI_MULTUS_DATAPATH`), Calico/Flannel CNI providers,
  allowlisted hostPath broker hotplug (`FLUXVM_HOSTPATH_BROKER`, colon-separated
  `FLUXVM_HOSTPATH_ALLOW`), and Firecracker block-staging shares (ext4 pack at
  launch — no virtio-fs upstream). Shim passes `FLUXVM_CONTAINER_KERNEL` on
  Firecracker creates and skips `shared_memory` for that backend.
  Operator env template: `deploy/containerd/env.example`.
  Phase orchestrator: `scripts/complete-secure-containers-phases.sh`.
- **Secure Containers promoted to GA.** RuntimeClass `fluxvm` /
  `containerd-shim-fluxvm-v2` is no longer labeled developer preview. Scope
  boundaries (not Kata-equivalent; Firecracker is block-staging not live
  virtiofs) remain in [docs/secure-containers.md](docs/secure-containers.md).

### Added
- **VM platform (Tier 2).** Label selectors (`GET /v1/vms?label=`,
  `fluxctl list -l`) and bulk `start/stop/restart/delete -l` (delete needs
  `--yes`). VM clone (`POST /v1/vms/{id}/clone`, `fluxctl clone-vm`) of a
  stopped VM with its data disks and labels. QEMU disks
  (`/v1/vms/{id}/disks`, `fluxctl disk list|attach|resize|detach`): qcow2
  data disks hot-added as `scsi-hd`, live `block_resize`. Serial console on a
  QEMU chardev socket teeing into `console.log`, over websocket
  `GET /v1/vms/{id}/serial` and `fluxctl serial`. Root or all-disk backup to
  standalone qcow2 (`POST /v1/vms/{id}/backup`, `fluxctl backup
  [--all-disks]`), live via one temporary snapshot. Label-driven scheduled
  snapshots with retention (`fluxvm.io/snapshot-every`,
  `fluxvm.io/snapshot-keep`). VM templates (`/v1/vm-templates`,
  `fluxctl vm-template`). `GET /v1/openapi.json` (public).
- **fluxctl remote mode.** `--server` / `FLUXVM_URL` (+ `--server-token` /
  `FLUXVM_TOKEN`) and saved `fluxctl context`s drive a remote daemon for the
  core VM verbs, including `serial` (websocket) and `events -f` (SSE); VM
  names resolve against the server.
- **Day-2 VM operations (Tier 1).** `restart`, `PATCH /v1/vms/{id}` (rename,
  labels), snapshot list/delete, lifecycle events (`state_dir/events.jsonl`,
  `GET /v1/events`, SSE `/v1/events/stream`, `fluxctl events -f`),
  `GET /v1/quotas/me`, VM name / UUID-prefix resolution in every fluxctl VM
  argument, `-o json|table|wide`, `fluxctl completions`, `fluxctl wait`, and
  console resize on SIGWINCH.
- **H4 in-tree hypervisor:** virtio-fs attach (virtiofsd + MMIO tag),
  FLUXKVM1 migrate export/import bundles, CPU hotplug (`max_cpus` /
  `KVM_CREATE_VCPU`) and disk hotplug validation. Control API actions
  `MigrateExport`/`MigrateImport`/`HotplugCpu`/`HotplugDisk`.

- **AppArmor profile covers `fluxctl build-image`.** Enforce-mode
  `deploy/apparmor/fluxvm` allows guestkit helpers (kmod/sync/mount/chroot),
  `/run/guestkit*/**`, `/tmp` staging, `owner /**` for specs outside
  `/var/lib/fluxvm`, `ipc_lock`, and NUMA sysfs. Smoke:
  `scripts/test-apparmor-build-image.sh` (CI on ubuntu image-customize).
  Fixes #107.
- **Remote seccomp NOTIFY policy RPC.** Opt-in
  `io.zyvor.seccomp.notify.mode=remote`: the guest broker asks the host over
  AF_VSOCK (`DEFAULT_SECCOMP_POLICY_PORT` / `io.zyvor.seccomp.notify.rpc-port`)
  before answering each notification. Shim listens on the host;
  `FLUXVM_SECCOMP_POLICY_RPC=continue|deny` (default deny) or
  `FLUXVM_SECCOMP_POLICY_RPC_URL` (HTTP POST). Timeouts/errors fail closed;
  syscall args stay off the wire. `addfd` remains local-only.
- **`deny_udp` Keep kill switch.** `VmNetworkPolicy.deny_udp` sets iface
  `reserved0` bit0; TC drops UDP/SCTP after DHCP (reason `udp-deny` / 12).
  Host-side only — no PacketWolf. Pairs with gateway-only broker/proxy ports.
- **Host admission, confinement, and QEMU migration receivers.** O(1) host quota ledger
  (including untracked migration receivers), `policy.require_catalog_names`, symlink-aware
  `allowed_image_dirs` / hostPath broker, optional `FLUXVM_VMM_SECCOMP` for QEMU/Cloud Hypervisor,
  AppArmor/SELinux packaging under `deploy/`, and `POST /v1/migration/receivers` for QEMU
  `-incoming defer`. `kubectl-fluxvm` covers console/exec/pause/resume/delete with SSH node
  hostname validation. Evidence: `scripts/record-baseline.sh`, `scripts/test-migration-receiver.sh`.
- **Phase 6 security profiles.** `CreateVmRequest.security_profile` (`standard` /
  `measured` / `confidential-snp` / `confidential-tdx`) with distinct requested vs
  achieved evidence, host capability discovery, fleet admission that still gates
  an explicit `node`, QEMU SNP/TDX providers, and measured software-test secret
  release. Hardware-free CI: `./scripts/test-security-profiles.sh` /
  [`.github/workflows/security-profiles.yml`](.github/workflows/security-profiles.yml).
  Docs: [docs/security-profiles.md](docs/security-profiles.md),
  [docs/guides/security-profiles-howto.md](docs/guides/security-profiles-howto.md).
  Measured never claims host-memory protection; `*_launch_verified` stays false
  until a real hardware run.
- **Firecracker sandbox templates.** Operator-authored templates with
  `"backend": "firecracker"` are no longer coerced to the in-tree FluxVm backend
  (volumes remain QEMU-only; Firecracker cells cannot use virtiofs).
- **Persistent sandbox volumes.** `POST /v1/sandboxes` accepts `volumes: [{name, guest_path, read_only?}]`.
  Each volume is a host directory under `sandbox.volumes_dir` (default `<state_dir>/volumes`), scoped per
  tenant, shared into the guest over virtiofs and mounted through an fstab line, so it survives sandbox
  replacement. A volume can be attached to one VM at a time. Volumes need a QEMU-backed sandbox: an
  operator-authored template whose `spec.json` says `"backend": "qemu"` is now honoured instead of being
  coerced to the in-tree backend (a client-supplied `spec` is still always the in-tree backend, so a client
  cannot pick QEMU or its `extra_args`). Guest paths are limited to `/home`, `/mnt`, `/data`, `/srv`, `/opt`,
  `/workspace`, `/root` and to `[A-Za-z0-9/_.-]` because they reach generated cloud-init commands.
  `GET /v1/sandboxes` now also lists QEMU-backed sandboxes. There is no size quota: the directory is only as
  bounded as its host filesystem. Snapshot and AutoPause remain in-tree-backend features.

### Fixed
- **Concurrent guest-agent token inject (NBD race).** Concurrent VM creates
  could fail with `/dev/nbd0p1 already mounted` or inject the wrong token
  because guestkit handed two mounts the same `/dev/nbdN` (#104). Fixed in
  sibling [guestkit#35](https://github.com/zyvorai/guestkit/pull/35) (v1.2.5):
  flock around allocate+connect. FluxVM CI/lab pick this up via the sibling
  guestkit checkout — rebuild/redeploy against guestkit ≥1.2.5; Keep can raise
  `ZYVOR_AGENT_SANDBOX_CREATE_CONCURRENCY` once that version is on the host.
- **Dataplane resume after failed/cancelled migration.** Quiesce from `migrate start` is cleared when
  start returns an error, when QEMU reports `Failed`/`Cancelled`, on later terminal status polls, and on
  `migrate cancel` — so abandoned migrations no longer leave the VM edge stuck rejecting new flows.
- **`kubectl-fluxvm` SSH option injection.** `DisposableVm.spec.node` / MicroVM runtime node must be a
  plain hostname and is passed as `ssh -- <node> -- …`.
- **Pod identities were never released.** `pod_identity::forget` had no caller, so every Secure Containers
  Pod left its `pod_uid` -> `pod_id` entry in `pod-ids.json` for the node's lifetime (110 entries had built up
  on the lab node). VM delete now releases it, unless another VM still carries the same Pod UID (a failed
  sandbox create is retried on a new VM that may already be running). Verified live, warm-pool and cold: the
  entry appears while the Pod runs and is gone after it is deleted.
- **A bridge-hotplugged NIC leaked its tap.** `hotplug_nic` (the warm-pool bridge-chain path) never set the
  VM's `tap_name`, and stop/delete clean the network only for a record that names its primary tap, so the
  `hn0…` tap outlived every claimed VM (found live: one stray tap after a warm-pool bridge Pod). It is now
  recorded with the first hotplugged NIC; verified live (no links left after delete).
- **Secure Containers: a Pod could not be deleted.** On a live k3s + Cilium node `kubectl delete pod`
  left Pods `Terminating` indefinitely (in `direct` and `bridge` mode alike). Three causes, all found on a
  clean, freshly restarted containerd:
  1. `fluxvm-container-agent` moved only the outer (reaper) process into the container cgroup, after it had
     already forked the workload, so the workload stayed in the agent's own cgroup. `Kill(all)` by cgroup missed
     it, the wrapper died on SIGTERM and orphaned it, and it kept the stdio pipes open, so containerd's
     `task.Delete` waited for EOF forever. The outer process now joins the cgroup before forking, and forwards
     SIGTERM/SIGINT/SIGHUP/SIGQUIT/SIGUSR1/SIGUSR2 to the workload (as runc's init does). This also means cgroup
     limits, the device policy and the in-guest network policy now actually apply to the workload.
  2. That in-guest policy (`bpf/fluxvm_guest_cgroup.bpf.c`) keyed inbound packets by
     `bpf_get_current_cgroup_id()`, the interrupted task's cgroup, so once workloads really were in their cgroup all
     inbound traffic was dropped (fail-closed). It now uses `bpf_skb_cgroup_id()`.
  3. containerd runs the shim's `delete` subcommand whenever one container's connection closes; it destroyed the
     whole Pod VM, powering the guest off under the still-running sandbox (StopPodSandbox then failed forever
     against a vanished VM). It now only destroys the VM when no other task remains.
  4. The shim process itself stayed behind after every Pod (one idle process per Pod). containerd closes the
     connection ~3 s after `Shutdown`, and ttrpc then drops the in-flight handler; the handler awaited the
     daemon's VM delete (a graceful guest power-off takes far longer), so it was cancelled before it signalled the
     shim to exit, and the VM record, CNI netns alias and shim were all left. The teardown now runs on a detached
     task, so it completes and the shim exits.
  5. Found while exercising the direct datapath live: two Pods created at the same instant raced on one fixed
     `pod-ids.json.tmp` (bare ENOENT, so the VM create was rejected and `auto` silently fell back to the bridge
     chain); the pod-id and ipcache stores now use a lock and unique temp files.
  6. `VmStore::update` was an upsert, so a late writer could resurrect a VM that `delete` had just removed; it now
     only replaces an existing record.
  7. A rejected direct create left a `failed` VM record behind on every `auto` fallback; the shim now removes it.
  8. With workloads truly inside their cgroup the OCI device policy is enforced, and containerd's default
     "deny all" would leave containers unable to open the standard devices; the agent now adds runc's default
     allowed-device list (unit-tested).
  8b. `/dev` inside a Secure Container was the image's empty directory, so `/dev/null`, `/dev/zero` and
     `/dev/urandom` did not exist (`iperf3`: "failed to open /dev/urandom"; `dd if=/dev/zero` failed). This
     predates the cgroup change (an A/B against the pre-fix agent behaves the same). The agent bind-mounted the
     container rootfs onto itself *non-recursively* before `pivot_root`, which dropped the `/dev` tmpfs the OCI
     mounts had just placed under it; the self-bind is now recursive. The nodes are also `chmod`ed after `mknod`,
     since `mknod` applies the umask. Verified live: `/dev/null` (writable by a non-root user), `/dev/zero` and
     `/dev/urandom` work, and `/dev`, `/dev/shm`, `/proc`, `/sys`, ConfigMap volumes and `resolv.conf` all survive
     the pivot.
  9. A NIC hotplugged into a warm-pool VM is enumerated by the guest a moment after `device_add` returns; the shim's
     guest network script now waits for it instead of failing with an empty "exit=1".
  Live result: a Pod is fully deleted in ~13 s with nothing left behind (no tap/veth links, netns aliases,
  QEMU, VM records, shim processes).

### Added
- **Warm-pool Pods can run containers.** A pool member keeps the virtiofs shares its template was created with,
  so a Pod's container rootfs (staging directory, kubelet volumes) could not be delivered and a warm-pool Pod
  never became Ready. New:
  `CreateVmRequest.shared_memory` (boot with shareable memory so shares can be hot-added; set it on pool
  templates), and `POST /v1/vms/{id}/hotplug/share` (admin, QEMU): starts a `virtiofsd` for a host directory and
  hot-plugs a `vhost-user-fs-pci` device onto one of the reserved top PCIe root ports (`fs{N}`, N = share
  index; the `virtiofsd` is respawned per port attempt because it serves one connection). With
  `FLUXVM_CONTAINER_WARM_POOL` the shim hot-adds the Pod's shares right after the NIC. Live: a Pod claimed from a
  warm pool was Ready in **7 s** (a cold Pod takes ~140 s), with the container started, `logs`, `exec`, a
  ConfigMap volume and `/dev` working; two shares hot-added, mounted, read and written from the guest.
  Pool templates must have no `shared_folders` of their own: the shim expects the Pod's shares to be `fs0…`.
- **Warm-pool Pods get their eBPF Pod identity.** A pool member is booted before any Pod exists, so a
  claimed VM never carried `pod_uid` and Pod-scoped network policy (`/v1/vms/{id}/network/pod-policy`,
  "VM has no associated Pod identity") could not apply to it. `POST /v1/pools/{name}/claim` now takes a
  `pod_uid` (validated: 1–128 of `[A-Za-z0-9._-]`, checked before a member is taken), the shim sends the Pod's
  UID with `FLUXVM_CONTAINER_WARM_POOL`, and the identity is minted when the NIC is hot-added. A bridge-chain
  hotplug (`hotplug_nic`) now also attaches the dataplane when the VM has a Pod identity (the direct hotplug
  already did). Live, direct and bridge: the record carries the Pod's UID, the eBPF meta `pod_id` equals the
  `pod-ids.json` entry, and setting a Pod-scoped policy on the claimed VM returns 200. Enforcement against
  peer traffic was not exercised.
- **Multus secondaries exercised live.** With Multus in the CNI chain (a reversible rename; Cilium's
  `cni-exclusive` had to be relaxed while testing and was restored), a Secure Container Pod annotated with a
  NetworkAttachmentDefinition got `net1`, with `auto` using the bridge chain and reporting why, `direct` refusing
  as documented, and host ⇄ guest `net1` reachable (3/3 both ways). Ordinary Pods keep working through
  Multus → Cilium.
- **Cilium CNI (Secure Containers)** — shim `FLUXVM_CONTAINER_CNI_PROVIDER`
  (`auto`/`cilium`/`generic`) with Multus-safe `netN` filtering, eth0-preferring
  L2 handoff, `configs/cilium-cni.toml`, `docs/cilium-cni.md`,
  `deploy/k8s/cilium/`, and `scripts/evidence-cilium-cni.sh`. Does not write
  Cilium private maps.
- **Direct (bridge-less) datapath** — an eBPF redirect between the outer device and the
  VM's tap in place of a bridge, with Cilium's `lxc*` hooks untouched
  (`docs/direct-datapath.md`). Secure Containers: shim
  `FLUXVM_CONTAINER_CNI_DATAPATH=bridge|direct|auto` (default `auto`; live
  Cilium + KVM evidence passed, `docs/benchmarks/evidence/direct-datapath-live-20260919T202359Z.txt`), tap created inside the Pod netns and handed to
  QEMU as a descriptor, warm-pool NICs via QMP `getfd`. Standalone: `network.direct`
  with `l2-uplink` (shared per-uplink steering maps, ARP steering by `guest_ips`,
  several VMs on one unbridged NIC), `MicroVM.spec.networkMode: direct`,
  `POST /v1/vms/{id}/hotplug/nic` `direct` body. Also: `redirect_peer` capability
  probe, packet-flow hop view for bridge-less VMs, `scripts/bench-direct-datapath.sh`
  (bridge vs direct forwarding cost), `scripts/evidence-direct-datapath.sh`.
- **S1 depth** — `scripts/e2e-networkpolicy-s1-depth.sh` proves mid-flow TCP
  kill after CT-clear revoke and SYN anti-replay under reconnect churn.
- **S2** — `scripts/evidence-networkpolicy-second-cni.sh` (second kubeconfig or
  nftables policy-engine stand-in) alongside `REQUIRE_MULTI_NODE=1` Set 17.
- **S9** — Kata P0/P1 matrix (`scripts/evidence-kata-p0p1-matrix.sh`,
  `tests/oci-fixtures/`), hostPath allowlist broker
  (`fluxvm.io/hostpath-allow` / `FLUXVM_HOSTPATH_ALLOW`), and
  `SECCOMP_IOCTL_NOTIF_ADDFD` notify mode (`io.zyvor.seccomp.notify.mode=addfd`).
- **S10 / S11** — `scripts/evidence-fleet-multihost.sh` and
  `scripts/evidence-migration-attached-vm.sh` wired into the Set 19 GA gate.
- **H2** — virtio-pci ECAM device at `00:01.0` with BAR0 sizing + ACPI MCFG.
- **H3** — vhost-net mem-table + VRING NUM/ADDR/BASE/KICK/CALL; kernel datapath
  kicks when rings are programmed (userspace pump remains fallback).

### Changed
- **CLI rename: `fluxvm-cli` → `fluxctl`** — crate path `crates/fluxctl`,
  package `fluxctl`, binary `/usr/local/bin/fluxctl` (clap name `fluxctl`).
  `fluxctl serve` is the control-plane daemon. Deploy/Makefile also install a
  `fluxvm` → `fluxctl` symlink for one release of command compatibility;
  prefer `fluxctl` in new scripts and docs.
- **README and social preview rewritten** — benefit-led hero, a "Proof & status" section
  tying each claim to its evidence, and a refreshed 1280×640 social image
  (`docs/assets/social-preview.svg` → `.png`). Every existing README anchor is preserved.

### Fixed
- **VM-edge eBPF program rejected on Linux 7.x** — `fluxvm_tc.bpf.o` exceeded the
  verifier's 1,000,000-instruction limit on 7.0 (the pod-policy rule scan inlined
  the whole rule match on each of 64 iterations, in both address-family paths). The
  per-rule match is now a global BPF function verified once (needs Linux >= 5.5);
  the object uses ~17% of the limit. `scripts/test-verifier-budget.sh` guards it,
  `scripts/test-pod-policy-verdict.py` proves matching is unchanged, and
  `scripts/test-ebpf-smoke.sh` (stale since Set 19: no `fluxvm_pridx` writes or
  binding) passes again.
- **Attempted the Set 9S guest `aya` ELF-parse fix** —
  `docs/secure-containers-set9s.md` hypothesized the guest LSM MAC test's
  intermittent "error parsing ELF data" failure as a version/feature-
  unification mismatch between `aya` 0.13.1 and the workspace's pinned
  `object 0.36.7`, naming a newer `aya`/`aya-obj`/`object` pin as the
  likely fix. Bumped `fluxvm-container-agent`'s `aya` dependency to
  `"0.14"` (pulling `aya-obj` to 0.3.0 and `object` to 0.39.1). `cargo
  build`/`cargo test -p fluxvm-container-agent` (30 tests) pass clean, no
  API breakage from the two non-patch bumps, and Set 8S's own
  `aya`-loaded `cgroup_skb` test was confirmed to genuinely execute under
  real root and pass. **Honest limit**: Set 9S's own test — the one that
  actually exercises the failing code path — could not be run at all on
  the available build host, even as root, because that host's kernel has
  no `bpf` in its active `lsm=` boot parameters. This means the bump has
  *not* been validated against the real failure mode; there is no more or
  less confidence it's fixed than before, only that it doesn't regress
  anything else. See `docs/secure-containers-set9s.md` for the full
  account — not yet root-caused to a confirmed fix.
- Fixed a stale Secure Containers CI gate: `secure-containers-coverage.yml`'s
  `go-controller`/`go-observer` jobs were still pinned to Go 1.23 via
  `actions/setup-go`, even though both
  `controllers/fluxvm-networkpolicy-controller` and
  `tools/fluxvm-policy-observer` require `go 1.27` in their own `go.mod` —
  every run failed outright at the toolchain-version check, before a
  single test ran. Switched both jobs to `go-version-file` pointing at
  each module's own `go.mod`, so this can't silently drift again.
- **`enforce_token_quotas` counted every VM on the node, not just the calling
  token's own, against `max_vms_per_token`/`max_memory_mib_per_token`** — the
  function's own prior comment called this "conservative," but with two
  tokens both configured with a quota of 10, the first token to reach 10 VMs
  blocked every *other* token from creating any more: a quota meant to
  contain one noisy tenant instead let that tenant deny service to every
  other tenant, the opposite of what a per-token quota is for. Fixed by
  stamping a new `CreateVmRequest.created_by_token` server-side in
  `create_vm`/`create_sandbox` from the authenticated caller (never trusted
  from the request body) and filtering by it. Deliberately *not*
  `skip_deserializing`: `fluxvm-storage::Store` round-trips every `VmRecord`
  through the same serde codec on every `list()`/`get()`, so a
  `skip_deserializing` field silently comes back `None` after the first
  storage round trip — this broke quota enforcement outright during
  development (caught by a failing regression test) before being fixed by
  relying on the handler's unconditional overwrite instead, proven by a
  dedicated spoofing test. `enforce_token_quotas` also moved from
  `fluxvm-api` into `VmManager` (`fluxvm-scheduler`) so `create_vm` and
  `create_sandbox` share one implementation — `create_sandbox` previously
  skipped quota enforcement entirely, a second real gap this closes. 3 new
  tests: cross-token isolation, request-body spoofing resistance, and a
  serde round-trip proving the persistence path the `skip_deserializing`
  attempt broke.
- **The sandbox HTTP proxy had no cap on the guest's response body** —
  `sandbox_proxy_inner` capped the *request* body at 16 MiB but the
  *response* read from the guest (`up.into_body().collect()`) had only a
  30s timeout, no size limit at all: a malicious or compromised guest could
  stream an effectively unbounded response for up to 30s per request, a
  straightforward host-memory-exhaustion primitive from inside any tenant's
  own sandbox. Fixed with one named constant,
  `SANDBOX_PROXY_MAX_BODY_BYTES` (16 MiB), now shared by both the existing
  request cap and a new response cap via
  `Limited::new(up.into_body(), SANDBOX_PROXY_MAX_BODY_BYTES).collect()`.
  Factored the handshake/send/receive half of `sandbox_proxy_inner` into a
  new `proxy_over_tcp` helper, testable without `CAP_SYS_ADMIN`/
  `connect_in_netns`: `oversized_guest_response_body_is_rejected_not_fully_buffered`
  streams a genuine over-cap response from a real loopback `TcpListener`
  standing in as the guest and asserts the proxy doesn't return it fully
  buffered.
- **The sandbox HTTP proxy routes had no role check at all** —
  `sandbox_http_proxy`/`sandbox_http_proxy_default_port` took no
  `Extension<Role>` parameter, unlike every other guest-reaching route
  (`sandbox_fs_read`, `sandbox_process`, `agent_exec`, `qga_exec`, ...),
  which all gate on `require_admin(role)?`. Since the route is registered
  with `any(...)`, a `read-only` token could issue arbitrary HTTP methods
  into a tenant's guest through it — the same shape as the already-fixed
  `POST /v1/egress/check` gap above, missed by that earlier audit because
  these two handlers return a bare `Response`, not `ApiResult<T>`, so the
  `require_admin` error needs `.into_response()` instead of `?`. Fixed by
  adding the same gate both handlers' siblings already have. 2 new tests
  (`readonly_token_cannot_call_sandbox_proxy`/
  `admin_token_can_reach_sandbox_proxy_role_gate`).
- **A real, currently-exploitable cross-tenant bypass on the short-form
  sandbox proxy route** — `extract_vm_uuid` only recognized `/v1/vms/` and
  `/v1/sandboxes/` path prefixes; `tenant_guard_middleware` silently no-ops
  when it returns `None`. The router registers a third, separately-named
  proxy route matching neither prefix, `/sandbox/{id}/{*path}`
  (`sandbox_http_proxy_default_port`) — the actual AI-agent-facing entry
  point per `docs/agent-sandbox-gaps.md`'s "Guest HTTP reverse proxy"
  description, distinct from the already-correctly-scoped long-form
  `/v1/sandboxes/{id}/http/{port}/{*path}` route. Any authenticated caller
  who knew or guessed another tenant's sandbox UUID could proxy HTTP
  traffic straight into that tenant's guest through this specific route.
  Fixed by teaching `extract_vm_uuid` the third prefix — no handler changes
  needed, `tenant_guard_middleware` already wraps the whole router as an
  outer layer. New test,
  `short_form_sandbox_proxy_route_is_tenant_scoped`, mirroring the existing
  `sandbox_id_routes_are_tenant_scoped_like_vm_routes` test exactly.
- **A wedged `fluxvm-hypervisor` child could hang `pause`/`resume`/`shutdown`/
  snapshot control requests forever** — `control::request` had no timeout on
  its Unix-socket round trip, so a stuck vCPU thread still holding `VmState`'s
  lock, or a hung KVM ioctl inside `dispatch()`, left the caller's
  `next_line().await` blocked with no way to notice or recover — the same
  class of "no timeout on I/O to something outside this process's control"
  bug already fixed for the sandbox HTTP proxy, below, just one layer down:
  the peer here is the hypervisor subprocess itself, not a guest. Every
  request kind now gets a default 15s bound, with snapshot save/restore
  (which chain pause + snapshot I/O + resume inside one call) given 45s of
  headroom. 4 new tests, including a regression test that reproduces the
  exact wedge (server accepts and reads the request, then never answers).
- **A `tap`+`netns=true` sandbox's HTTP proxy hung indefinitely instead of
  reaching the guest** — `sandbox_proxy_inner` connected via a plain
  `reqwest::Client`, which always dials from the calling thread's ambient
  network namespace; a netns-sandboxed guest's `guest_ip` is only routable
  from inside that VM's own namespace, so every request over this path
  silently hung until timeout (vsock-based guest exec/file access was
  unaffected, since vsock doesn't route through the guest's netns at all —
  a fully healthy guest looked completely unreachable over HTTP alone). New
  `connect_in_netns()` `setns()`s a throwaway `std::thread` (never tokio's
  blocking pool, which reuses threads and would leak the namespace change
  into unrelated work) before calling `connect()`, then hands the connected
  socket back to the async runtime; since `reqwest` has no way to accept a
  pre-connected socket, the proxy now speaks HTTP/1.1 directly over that
  stream via `hyper`. Two related framing/hang bugs surfaced once this path
  was actually exercised end-to-end and fixed alongside it: forwarding the
  inbound `Content-Length`/`Transfer-Encoding` headers onto hyper's own
  `Full` body (which computes its own) duplicated them, leaving the guest's
  HTTP server waiting on body bytes that were never coming on any non-empty
  request; and the guest-response body read had no timeout of its own,
  so a guest that accepted a request but never finished its response body
  hung the whole proxy call, while forwarding the guest response's
  `Connection`/`keep-alive` headers onto the caller's own connection made
  the caller's pool try to reuse a connection axum had already closed,
  surfacing as an unexplained "connection closed before message completed".
- **A Firecracker guest kernel could block forever on `getrandom()` before
  its CRNG was seeded** — with no fast entropy source (no RDRAND passthrough,
  no virtio-rng), a guest boots with `crng_init=0`, and anything that calls
  `getrandom()` before enough environmental noise accumulates — in practice,
  the guest's own init/runtime startup — blocks indefinitely, indistinguishable
  from a hung process from the outside: alive, no output, nothing listening.
  `firecracker_config()` now unconditionally attaches Firecracker's built-in
  entropy device, and `FluxVmBackend`'s default kernel command line adds
  `random.trust_cpu=on rdrand=force` so the guest trusts RDRAND directly and
  seeds fully at boot even without a virtio-rng driver built into its kernel.
- **`start_from_snapshot` silently ignored a `loadvm_tag` on `Firecracker`/`FluxVm`
  VMs instead of rejecting it** — `create_vm_snapshot` (the save side) already
  correctly bails with "snapshot not supported for backend ..." for every
  backend but `Qemu`/`CloudHypervisor`, but `start_from_snapshot` (the
  restore side) had no matching check of its own: it set `loadvm_tag` on the
  launch request and called `start_impl` unconditionally. Neither
  `FirecrackerBackend`'s nor `FluxVmBackend`'s `launch` ever reads
  `req.loadvm_tag` at all, so a `start_from_snapshot` call against either
  backend silently produced an ordinary cold boot instead of a restore —
  the caller believed they got a VM resumed from saved state when they
  silently didn't, with no error naming the mismatch. New
  `snapshot_backend_error` is now shared by both the save and restore
  paths so they can never drift apart again. 2 new tests.
- **`fluxvm-cloud-hypervisor`'s `snapshot_save` had the exact same
  resume-failure-discard bug as `fluxvm-qemu`'s, below** — found while
  auditing every other `let _ = ...`-discarded `Result` across the crates
  that fix didn't already cover. `snapshot_save` pauses (`ch-remote pause`),
  takes the snapshot (`ch-remote snapshot`), then resumes
  (`ch-remote resume`) — but the resume call's result was also a bare
  `let _ = ...`, so a resume failure *after a successful snapshot* still
  returned `Ok(())`, leaving the VM silently paused with no error surfaced.
  Fixed the same way: both failure combinations are now reported
  explicitly. 4 new tests against a scripted fake `ch-remote` shell script
  (this backend shells out to a real binary rather than a QMP socket),
  covering the success path, resume-fails-after-save-succeeds, both-fail,
  and snapshot-fails-but-resume-succeeds.
- **`fluxvm-qemu`'s internal-snapshot resume failure was silently discarded** —
  `snapshot_save` pauses a running VM (QMP `stop`), takes the internal
  `savevm` snapshot, then resumes it (QMP `cont`) — but the `cont` call's
  result was a bare `let _ = ...`, so a resume failure *after a successful
  snapshot* still returned `Ok(())`. A caller acting on that `Ok` believed
  the VM was still running when it had actually been left paused, with no
  error surfaced anywhere to explain why. Fixed: both failure combinations
  (snapshot failed and/or resume failed) are now reported explicitly,
  naming which one happened; a snapshot that saved fine but failed to
  resume now returns an error saying exactly that, rather than a clean
  `Ok(())`. 4 new tests against a scripted fake QMP socket, covering the
  success path, resume-fails-after-save-succeeds, both-fail, and the
  already-paused VM (never told to `stop`/`cont` at all) case.
- **Warm pools (`/v1/pools`) had no tenant scoping at all** — the same gap
  as sandboxes above, in the same audit pass: `list_pools` had no tenant
  filter, `get_pool`/`delete_pool`/`claim_pool` (name-keyed, so
  `tenant_guard_middleware`'s UUID-based extraction never covered them
  either way) had no tenant check, and `create_pool` never forced the
  caller's own token `tenant` onto `spec.template.tenant`. The last one
  is the most consequential: every member ever backfilled from an
  untenanted pool inherits `template.tenant` unchanged, so a tenant-scoped
  admin token creating a pool without this fix would have produced members
  no tenant-scoped token — including its own creator, after claiming one —
  could ever reach via `/v1/vms/{id}/...`. Fixed: `create_pool`
  inherits/rejects the token tenant on `spec.template` exactly like
  `create_vm`; `list_pools` filters by tenant like `list_vms`;
  `get_pool`/`delete_pool`/`claim_pool` 404 for a mismatched tenant before
  reaching the underlying `VmManager` call; `claim_from_pool` additionally
  rejects (and cleans up, matching its own existing resume-failure
  cleanup) a claim whose resumed member's tenant doesn't match the
  claiming token's. 6 new tests.
- **Sandboxes (`/v1/sandboxes`) had no tenant scoping at all** —
  `tenant_guard_middleware` only ever recognized `/v1/vms/{id}...` paths, so
  every `/v1/sandboxes/{id}/...` route (snapshot, `fs/read`, `fs/write`,
  `process`) was reachable by any tenant-scoped token for any tenant's
  sandbox by UUID, not just its own; `list_sandboxes` had no tenant filter
  at all, unlike `list_vms`; and `create_sandbox` never forced the caller's
  own token `tenant` onto the resolved spec the way `create_vm` already
  does, so a tenant-scoped admin token could create a sandbox with no
  tenant at all, or an explicit `spec.tenant` naming a *different* tenant
  outright — either would have made the per-record tenant check
  meaningless for that sandbox from the moment it was created. Found by
  auditing tenant-scoping coverage across every `VmRecord`-backed id space,
  not just `/v1/vms`, following the same "audit every X for a Y" method
  that already found the `egress/check` gap below. Fixed: `extract_vm_uuid`
  now also recognizes `/v1/sandboxes/{id}...` (a sandbox is a `VmRecord`
  like any other); `list_sandboxes` filters by the caller's token tenant
  exactly like `list_vms`; a new `enforce_sandbox_tenant`
  (`fluxvm-scheduler::sandbox`) inherits/rejects the token tenant on the
  resolved spec, covering both the `template` and explicit-`spec` paths
  uniformly. 6 new tests (4 pure unit tests on `enforce_sandbox_tenant`, 2
  router-level regression tests proving cross-tenant list/id-route access
  is denied).
- **`POST /v1/egress/check` had no role check at all** — every other mutating
  route calls `require_admin`, but this one never did, so a `read-only`
  bearer token could call it directly and get back a real secret: when the
  checked host matches a configured `[sandbox] credential_vault` entry, the
  response includes that entry's plaintext `inject_authorization` value,
  which only an `admin` caller should ever see. Found by auditing every
  mutating route in `fluxvm-api::router` for a `require_admin` call — this
  was the only one missing it. Now returns 403 for `read-only` tokens,
  matching `docs/api.md`'s own documented RBAC contract ("any mutating
  route ... returns 403"). 2 new tests
  (`readonly_token_cannot_call_egress_check`/
  `admin_token_can_call_egress_check`).

### Added
- **F1 Hubble SID attribution** — `packetflow::from_flow_record_attributed`
  overlays CEP / Cilium-agent SecurityIdentity onto hubble observe flows
  (source + peer-VM destination); Fabric CT id remains the fallback. Never
  writes Cilium private maps.
- **F2 Prometheus scrape for `:9108`** — microvm node-agent exposes
  `MICROVM_METRICS_ADDR=0.0.0.0:9108` with scrape annotations;
  `deploy/k8s/microvm/servicemonitor.yaml` + `deploy/prometheus/fluxvm-scrape.yaml`.
- **S8 Observer evidence path** — `scripts/evidence-policy-observer-scrape.sh`
  archives `/metrics` + RSS into `docs/benchmarks/evidence/`.
- **H1 FLUXKVM1 v3 virtio live-state** — snapshot packs/restores virtio queue
  rings + status/features; disk/TAP paths still from boot config.
- **H3 vhost-net partial bind** — `VHOST_SET_OWNER` + `VHOST_NET_SET_BACKEND`
  for queues 0/1; VRING GPA / mem-table programming remains follow-up.
- **Firecracker capability-figure adoption** — [docs/capability-figures.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/capability-figures.md)
  maps FC design/SPEC targets (≤5 MiB overhead, ≤125 ms boot, 5 microVMs/core/sec)
  onto FluxVM benches and threat-containment layers. `[jailer] enforce` (or
  `auth.require` + non-loopback listen) fail-closes serve/launch unless jailer
  is enabled; jailed boots default to `8250.nr_uarts=0`. Create fields
  `net_mbit_limit` / `net_pps_limit` / `blk_mbit_limit` / `blk_ops_limit` wire
  Firecracker virtio `rate_limiter` JSON. Benches report
  `mutation_per_core_sec`, `boot_to_ready_ms`, optional VMM RSS.
- **Positioning** — FluxVM is no longer framed as a “Disposable Compute Engine”;
  it is a general Rust-native VM control plane. Disposable / short-lived
  workloads remain a supported use pattern (optional TTL, CoW), not the product
  identity. `DisposableVm` CRD name unchanged.
- **Firecracker adoption reframed for general CP** — [docs/capability-figures.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/capability-figures.md)
  splits Track A (production isolation for all guests) vs Track B (optional
  microVM density). Virtio rate limits now propagate through `fluxvm-hypervisor`
  BootConfig as well as the plain Firecracker backend; added
  `configs/production-hardening.toml` and NEXT-FEATURES FC1–FC3.
- **FC1–FC3 complete (multi-backend)** — oversub policy defaults +
  [docs/oversubscription.md](docs/oversubscription.md); static `cpu_template`
  for Firecracker/FluxVm-firecracker; `/v1/vms/{id}/snapshot` for Firecracker
  and FluxVm (CH/QEMU already supported).
- **`GET /fleet/nodes/{name}`** — exactly one node's own fleet record
  (`healthy`/`cordoned`/`labels`/free-capacity), without a caller having to
  fetch and filter the whole `GET /fleet/nodes` list just to check one
  node's state in isolation. `404` for a name that was never registered,
  matching the status `cordon`/`uncordon`/`deregister` already use for the
  identical case on this same path segment (unlike
  `GET /fleet/nodes/{name}/vms`'s `400`, since that route's unknown-name
  case is a bad *proxy target*, not a missing *resource*). `fluxctl fleet
  node NAME` is the matching CLI form.
- **Label/`nodeSelector`-aware placement for the fleet registry** —
  automatic `POST /fleet/vms` placement was purely capacity-based
  (`pick_best_capacity` scored nodes only on residual vCPU/memory), with no
  way to express "only nodes in zone X" or "only nodes with a GPU" short of
  pinning an exact `--node`, which throws away all failover. `NodeInfo`/
  `RegisterRequest` gain a `labels: HashMap<String, String>` (serde-default,
  backward compatible with an older node agent that predates labels);
  `fluxvm-agent node` gains a repeatable `--label key=value` flag, carried
  on every heartbeat. `POST /fleet/vms` accepts an optional `"nodeSelector"`
  object; placement now filters candidates to nodes whose labels are a
  superset of it (Kubernetes `nodeSelector` semantics) before scoring
  capacity, threaded through every retry of the failover loop below, not
  just the first pick. An unmatched selector fails with a clear 503 naming
  it. An explicit `"node"` target still bypasses the selector entirely,
  same as it bypasses cordoning. `GET /fleet/nodes` now reports each node's
  labels; `fluxctl fleet create --node-selector key=value` is the matching
  CLI form. 10 new tests.
- **Automatic fleet-wide VM placement now fails over to the next-best node
  when the first pick is unreachable**, instead of hard-failing the create
  outright. `pick_best_capacity` chooses the highest-residual-capacity node
  using only heartbeat data; a node only gets excluded once its heartbeat
  has gone stale past `HEALTHY_WINDOW_SECS` (30s), so a node that crashed,
  hung, or dropped off the network moments after its last heartbeat still
  looked "healthy" and got picked, hard-failing the create even while other
  schedulable nodes sat idle. New `pick_best_capacity_excluding` (exclusion-
  set variant; `pick_best_capacity` is now a thin wrapper, so existing call
  sites/tests are unaffected) and a `DispatchError::{Unreachable,Rejected}`
  split: an unreachable node (connection failure, or a response that isn't
  valid JSON) is excluded and the next-best remaining candidate tried,
  looping until one accepts the create or every schedulable node has been
  tried; a node that reached its own `fluxctl serve` and explicitly rejected
  the request (bad fields) is never retried elsewhere, since every other
  node would reject the identical body identically. An explicit `"node"`
  target is unaffected — still a single, non-retried attempt, so a caller
  who pinned a node gets an honest failure instead of a surprise landing
  somewhere else. 4 new tests.
- **`fluxctl fleet` — CLI parity for the fleet registry's REST API**
  (`nodes`, `cordon`, `uncordon`, `deregister`, `capacity`, `create`,
  `vms`, `node-vms`, `delete`, `node`). Every fleet operation used to mean
  a raw `curl` call; this gives `fluxvm-agent central`'s multi-host fleet
  registry the same CLI-parity treatment `migrate`/`ping`/`copy-to` already
  gave the per-node REST API, just against the central registry instead of
  a node's own `fluxctl serve`. New `crates/fluxctl/src/fleet_client.rs`,
  a thin `reqwest`-based client speaking the same opaque-JSON boundary
  `fluxvm-agent::central` itself uses (it treats `CreateVmRequest`/
  `VmRecord` bodies as opaque JSON rather than depending on `fluxvm-core`,
  and this client sits on the other side of exactly that boundary). Real
  integration tests spin up the actual `fluxvm-agent::central` router, not
  mocks.
- **`GET /fleet/capacity`** — a fleet-wide aggregate distinguishing total,
  free, and schedulable capacity (a cordoned or unhealthy node still counts
  toward total/free but not schedulable), closing the gap between
  `GET /fleet/nodes` listing per-node numbers and there being any single
  answer to "how much room is left in the fleet right now."
- **`fluxctl resources` — CLI parity for the cgroup resource patch.**
  `POST /v1/vms/{id}/resources` has existed since cgroup v2 resource control
  landed, but was explicitly left REST-only when `freeze`/`thaw`/`frozen`
  closed the rest of this section's CLI gap (see that entry above): it takes
  a multi-field `ResourcePatch` that deserved real flag design instead of a
  JSON blob shoved onto the command line. `fluxctl resources <id>
  [--cpu-quota-percent N] [--memory-max-bytes N] [--io-weight N]
  [--pids-max N] [--cpuset-cpus SPEC]` maps one flag per `ResourcePatch`
  field and preserves its "only touch what's set" contract exactly — a
  field omitted from the command line is left alone, not reset — with the
  CLI itself refusing a bare `fluxctl resources <id>` with no flags at all
  (a plain `bail!` in the match arm; clap's own `Option`-only shape has no
  way to express "at least one of these" at the parser level) rather than
  silently issuing a no-op `POST`. `--cpuset-cpus` accepts the exact set
  syntax `cpuset.cpus`/`cpuset.cpus.effective` themselves read back in
  (`"0-3"`, `"0,2,4"`, `"0-1,4-5"`, per `fluxvm_cgroup::cpuset`'s own
  `parse_set`/`format_set`), via a new, independent `parse_cpuset_spec` that
  additionally rejects an empty string (ambiguous here, since "leave
  cpuset pinning untouched" is already expressed by omitting the flag) and
  a reversed range like `"5-2"` — which the existing cgroup-side parser
  would silently expand to an empty range under plain `start..=end` and
  apply as "pin this VM to no CPUs at all," a typo failing open into a
  much worse outcome than a parse error. 17 new tests: CLI-argument-parsing
  coverage per flag and for all five together, the "parses fine at the
  clap layer but the match arm still refuses zero flags" split, a
  distinctness check against `freeze`/`pause`, and dedicated
  `parse_cpuset_spec` coverage of every accepted and rejected shape.
  Verified building, `cargo test -p fluxctl` (50/50), `cargo clippy -p
  fluxctl --no-deps` (clean against this change), and `cargo fmt -p
  fluxctl -- --check` on the Linux remote (this crate doesn't build on
  macOS, same as always). `set_resources` itself is unchanged and was
  already verified against real `memory.max`/`cgroup.procs` files by
  `scripts/test-cgroup-resources.sh` when the REST route first landed —
  this only adds a CLI front end for it.
- **`fluxctl freeze`/`thaw`/`frozen` — CLI parity for the cgroup v2 freezer.**
  `POST /v1/vms/{id}/freeze`, `POST .../thaw`, and `GET .../frozen` have
  existed since cgroup v2 resource control landed (see "Resource control
  (cgroup v2)" further down this changelog), but — like `resources`,
  `stats`, and `pressure` alongside them — there was no CLI form at all;
  triggering one meant a raw `curl` call. This one mattered more than the
  other three cgroup routes because it's easy to reach for by mistake:
  `freeze`/`thaw` act on the cgroup freezer directly (`cgroup.freeze`),
  stopping every process in the VM's `fluxvm.slice/{id}.scope` at the
  kernel level, which is a different mechanism from `pause`/`resume`
  (already CLI-native) — those go through the VMM's own control socket
  (QMP `stop`/`cont` for QEMU, `ch-remote pause`/`resume` for Cloud
  Hypervisor) and do nothing to help when that socket itself is wedged,
  exactly the case `freeze` covers. `fluxctl freeze <id>` and `fluxctl thaw
  <id>` call `VmManager::freeze`/`::thaw` directly; `fluxctl frozen <id>`
  reports the freezer's current state as `{"frozen": true|false}` without
  changing anything, matching `GET .../frozen` exactly. All three are
  bodyless GETs/POSTs against an existing `VmManager` method, so no new
  wire types were needed; `resources`/`stats`/`pressure` stay REST-only —
  `resources` takes a multi-field patch that deserves real flag design of
  its own, and the other two are read-only introspection with no CLI
  urgency yet. 7 new CLI-argument-parsing tests, including one proving the
  three new commands aren't accidentally aliased to each other or to
  `pause`/`resume`.
- **`fluxctl migrate start`/`status`/`cancel` — CLI parity for live migration.**
  `POST /v1/vms/{id}/migration/start`, `GET .../migration/status`, and
  `POST .../migration/cancel` have existed since the QEMU (and, more
  recently, Cloud Hypervisor) source-side live-migration transport landed
  (see docs/runtime-boundary.md's runtime contract v1), but triggering one
  meant a raw HTTP call with a hand-built JSON body — there was no CLI
  equivalent at all, unlike every other VM lifecycle operation. This closes
  that gap for the standalone mode the runtime-boundary doc already calls
  out: a deployment with no Fabric orchestrator driving these routes over
  HTTP still needs a way to move a VM off a node by hand.
  `fluxctl migrate start <id> --destination <tcp:host:port|unix:/path>
  [--mode pre-copy|post-copy] [--bandwidth-mbps N] [--max-downtime-ms N]
  [--multifd-channels N]` requires the VM to already be `Running` and
  refuses anything but a `tcp:`/`unix:` destination, same shared allowlist
  the REST route already validated against (`exec:` included, so this can't
  become an arbitrary shell invocation on the source host); `--mode` takes
  exactly `MigrationMode`'s own kebab-case wire spelling rather than a
  second CLI vocabulary for the same two values. `migrate status`/`migrate
  cancel <id>` stay QEMU-only — Cloud Hypervisor's `send-migration` is
  fire-and-forget with no status-polling or cancellation primitive of its
  own — and now surface that as a clear CLI error instead of only being
  discoverable by reading the REST handler's source. 5 new
  CLI-argument-parsing tests plus 2 for the `--mode` parser; verified on the
  Linux remote alongside the rest of this crate's suite.
- **`fluxctl ping`/`copy-to`/`copy-from` — CLI parity for the vsock guest
  agent's health check and file transfer.** The REST API has exposed
  `POST /v1/vms/{id}/agent/put-file` and `.../get-file` since the guest
  agent itself gained `PutFile`/`GetFile` (see the "Add vsock guest agent
  file transfer" entry further down this changelog), but the CLI only ever
  grew an `exec` command alongside them — copying a file into or out of a
  VM meant hand-rolling the HTTP call yourself, base64 and all, with no
  local equivalent of the `scp`-style ergonomics `exec` already gets.
  `fluxctl copy-to <id> <local> <remote> [--mode <bits>]` reads a local file,
  rejects anything already over the guest agent's own
  `MAX_FILE_TRANSFER_BYTES` cap before spending a base64 encode and a vsock
  round trip on content that would just be rejected guest-side anyway, and
  writes it in; `fluxctl copy-from <id> <remote> <local>` reads it back out
  and restores the guest-reported Unix permission bits on the local copy,
  not just its bytes — a copied-out private key or script keeps behaving
  the way its mode implies instead of landing at this process's umask
  default. `fluxctl ping <id>` adds the missing health check for this same
  channel: `qga ping` has covered the separate QEMU guest-agent socket for a
  while, but there was no way to ask "is the plain vsock agent even up"
  without spending a real `exec` round trip to find out — a new
  `VmManager::agent_ping` (and `POST /v1/vms/{id}/agent/ping`, gated the
  same as every other agent route) answers that with one `AgentRequest::Ping`
  instead. New CLI-argument-parsing tests for all three commands, plus unit
  tests for the size-cap check and the base64-decode-and-restore-mode path
  `copy-to`/`copy-from` are built on.
- **All-features GitHub CI** — `.github/workflows/all-features.yml` runs portable
  suites on `push` to `main` and `workflow_dispatch` (vsock CSM, Network Fabric
  preflight/enable dry-run, devops gates, Secure Containers units + use-case
  matrix, Sentinel/intelligence static). `ci.yml` adds an explicit virtio-vsock
  CSM filter; `network-fabric.yml` path-filters and runs preflight + enable
  dry-runs after installing BPF objects. `docs/DEVOPS.md` documents
  `vars.FLUXVM_*` and self-hosted lab labels. Privileged/live lanes stay opt-in.
- **In-tree FluxVM KVM virtio-vsock host→guest CSM** — `fluxvm-hypervisor`
  previously bound the Firecracker-style unix socket and advertised the MMIO
  device so the guest driver could bind, but drained TX without parsing
  packets and never accepted `CONNECT`, so guest-agent ping/exec could not
  complete on `fluxvm_engine=kvm`. The device now implements the Firecracker
  unix proxy handshake (`CONNECT <port>\n` → virtio REQUEST → guest RESPONSE
  → `OK <host_port>\n`) plus RW/credit/shutdown bridging for host-initiated
  streams. Guest→host `uds_path_<port>` muxer remains deferred. Unit tests
  cover header codec, CONNECT parsing, and CONNECT→REQUEST→OK→RW.
- **Network Fabric eBPF enablement UX** — new
  `scripts/network-fabric-preflight.sh` (bpffs, bpftool/tc, BPF object,
  systemd MEMLOCK/paths); `enable-network-fabric-ga.sh` merges from
  `configs/network-fabric-{ga,lab}.toml` (SoT), supports `--lab` soft
  profile, schema-v4 managed markers, and post-restart health hints. README /
  `config.example.toml` / production-dataplane runbook surface the one-liner.
  Global default remains `mode=legacy`.
- **`GuestImage.spec.kernel` now actually reaches the VM it boots** — the
  field has existed on `GuestImageSpec` since `GuestImage` was introduced
  (`docs/microvm.md` already documented it as an "optional ... `kernel`"),
  but nothing downstream ever read it: `images::guest_image_host_path` only
  ever surfaced the disk image, `fluxvm_client::create_body` never emitted a
  `"kernel"` key in the `POST /v1/vms` body, and `MicroVMSpec` itself has no
  `kernel` field to carry one — so a GuestImage catalogued for Firecracker's
  direct-kernel boot silently had no way to actually get its kernel to the
  VM it named. `CreateVmRequest.kernel` (`fluxvm-core`) and the scheduler's
  own Firecracker-eligibility check (`req.kernel.is_some()`) were already
  real and load-bearing on the `fluxctl serve` side — the microvm CRD layer
  was the missing link. Wired now: `guest_images::reconcile` verifies
  `spec.kernel` is present on the node (same fail-closed contract as
  `spec.sha256` above — a GuestImage naming a kernel that isn't staged is
  never marked Ready, never launches a guest with no kernel or a stale one
  reused from a same-named entry) and records the confirmed path in a new
  `status.kernelPath`. `node_agent::resolve_image` now resolves both the
  disk path and `status.kernelPath` from the same GuestImage lookup, and
  `FluxVMClient::create_vm`/`create_body` take an added `kernel: Option<&str>`
  forwarded straight onto the create request. Warm-pool templates
  (`pools::reconcile` → `ensure_pool`) are unaffected — they don't resolve
  the GuestImage catalog for their `image` field either, so pool templates
  must still name a direct disk image, matching existing behavior. 9 new
  unit tests (`guest_images::resolve_kernel`, `images::guest_image_kernel_path`,
  `fluxvm_client::resolved_kernel_is_forwarded`). Docs:
  [docs/microvm.md](docs/microvm.md#guestimage),
  [docs/tutorials/microvm/05-guestimage.md](docs/tutorials/microvm/05-guestimage.md)
  (new "catalog a direct-kernel-boot image" section). Verified with `cargo
  build`/`cargo test`/`cargo clippy --no-deps`/`cargo fmt --check` on macOS
  and the real Linux build host — no live Firecracker guest was booted
  end-to-end to confirm the forwarded `kernel` path actually produces a
  working direct-kernel boot; that's a hardware/root capability this
  environment doesn't have, so it's verified by code inspection of the
  already-existing `fluxvm-core`/scheduler kernel handling plus these unit
  tests, not a live run.
- **`GuestImage.spec.sha256` is now actually verified** — the field has
  existed on `GuestImageSpec` since `GuestImage` was introduced (`docs/microvm.md`
  already documented it as an "optional `sha256`"), but nothing in
  `guest_images::reconcile` ever read it: any file staged at `spec.source`
  flipped `status.ready=true` regardless of its contents, so a corrupted
  transfer or an operator staging the wrong file under the right path was
  silently handed to every `MicroVM` naming that catalog entry — no error,
  no signal, just a guest that boots off the wrong disk. Fail-closed now:
  when `spec.sha256` is set, the reconciler hashes the staged file and
  compares before `status.ready` flips true; a mismatch leaves
  `status.ready=false`, clears `status.path`, and reports
  `status.message: "sha256 mismatch: expected <spec>, got <actual>"` so the
  cause is visible on `kubectl get gimg -o yaml` rather than a `MicroVM`
  stuck unexplainably Pending against a Ready-but-wrong image. A GuestImage
  with `spec.sha256` unset keeps today's behavior exactly (Ready as soon as
  the file exists) — this is opt-in, not a change to any existing manifest's
  observed lifecycle. Re-hashing a multi-GB disk image on every 30s
  reconcile forever would be its own quiet cost, so the digest is only
  recomputed when the staged file's size/mtime or the requested `spec.sha256`
  itself changes since the last successful check — a new internal
  `status.verifiedSignature` field (`"{len}:{mtime}:{sha256}"`) is the cache
  key, so an unchanged file costs one `stat()` per reconcile instead of a
  full re-read. New `sha2` dependency in `fluxvm-microvm` — already vetted
  and present in the workspace via `fluxvm-image`'s own catalog signing,
  which uses the identical `expected .../got ...` mismatch message
  convention (`fluxvm-image::verify_sha256`) this mirrors for consistency.
  8 new unit tests in `fluxvm-microvm::guest_images` (`verify_staged_file`
  and its `signature`/`hash_file` helpers are plain functions against real
  temp files via `tempfile`, matching this crate's existing
  `jobs::ttl_expired`/`policy` convention of keeping reconcile decisions
  testable without a cluster): no-`sha256` short-circuit, matching digest,
  case-insensitive comparison, mismatch clears `path`, a missing file fails
  closed even without a `sha256` requirement, a fresh cache hit is trusted
  without re-hashing, and changing the requested digest invalidates a stale
  cache entry rather than trusting it. Docs:
  [docs/microvm.md](docs/microvm.md#guestimage),
  [docs/tutorials/microvm/05-guestimage.md](docs/tutorials/microvm/05-guestimage.md)
  (new "verify the staged file's digest" section). Verified with `cargo
  build`/`cargo test`/`cargo clippy --no-deps`/`cargo fmt --check` on macOS
  (`fluxvm-microvm` builds there) and on the real Linux build host — no live
  k3s cluster exercised this end to end, so the `MicroVM` reading a stale
  `status.path` from a since-invalidated GuestImage is verified by code
  inspection of `images::guest_image_host_path` (unchanged; it already
  requires `status.ready`) plus these unit tests, not a live cluster run.
- **`MicroVMJob.spec.ttlSecondsAfterFinished` now actually does something** —
  the field has existed on the CRD since `MicroVMJob` was introduced (it's
  right there in `MicroVMJobSpec`, and `examples/microvm/microvmjob.yaml`
  never set it), but nothing in `jobs::reconcile` ever read it: a finished
  Job — and every child `MicroVM` it created along the way — sat around
  forever until an operator ran `kubectl delete mvmj` by hand. CI-style
  fan-out workloads (`MicroVMJob`'s own documented use case in
  `docs/tutorials/microvm/02-job.md`) are exactly the kind that create a lot
  of these and finish quickly, so this was a slow, silent resource leak
  every run added to. Fixed the same way Kubernetes' own `Job` TTL
  controller works: the reconciler now stamps a new `status.finishedAt`
  (RFC3339) the first reconcile that observes a terminal phase
  (`Succeeded`/`Failed`) — set once and carried forward unchanged on every
  later reconcile, so restarting the controller or re-reconciling an
  already-finished Job can never push its deletion out — and once
  `now >= finishedAt + ttlSecondsAfterFinished`, deletes the `MicroVMJob`
  object outright. Deleting it is enough: its child `MicroVM`s already carry
  a `controller_owner_ref` back to the Job (set when `jobs::reconcile`
  creates them), so Kubernetes' own garbage collector cascades the delete to
  them, and each child's own finalizer-driven cleanup (shadow Pod,
  EndpointSlice, node-agent-side VMM teardown — unchanged, in
  `controller.rs`) runs exactly as it would for a `kubectl delete mvm` today.
  A Job with `ttlSecondsAfterFinished` unset keeps today's behavior exactly
  — this is opt-in per Job, not a change to any existing manifest's
  observed lifecycle. The reconcile's own requeue interval is now
  TTL-aware too (`next_requeue`): it sleeps until the TTL deadline instead
  of the previous fixed 10s poll, clamped to a 1s floor and the existing 10s
  ceiling, so a short TTL is honored promptly rather than waiting up to one
  more full poll interval after it expires. 7 new unit tests in
  `fluxvm-microvm::jobs` (`ttl_expired`/`next_requeue` are pure functions,
  matching this crate's existing `policy`/`capacity` convention, so no
  cluster is needed to exercise the TTL math: not-yet-expired, expired-at-
  and-past-the-deadline, a zero-TTL expiring immediately, the no-TTL steady
  cadence, mid-countdown sleep length, capping at the steady ceiling for a
  far-off TTL, and flooring at 1s when a reconcile lands essentially exactly
  on the deadline). Docs:
  [docs/microvm.md](docs/microvm.md#microvmjob),
  [docs/tutorials/microvm/02-job.md](docs/tutorials/microvm/02-job.md),
  `FEATURES.md`'s "MicroVM" bullet; `examples/microvm/microvmjob.yaml` now
  sets `ttlSecondsAfterFinished: 300` to show the shape. Verified with
  `cargo build`/`cargo test`/`cargo clippy --no-deps`/`cargo fmt --check`
  both on macOS and on the real Linux build host (`fluxvm-microvm` builds
  on both) — no live k3s cluster exercised this end to end, so the
  ownerReference-cascade-to-a-real-finalizer-cleanup path is verified by
  code inspection of the existing, unchanged `controller.rs` cleanup path
  plus these unit tests, not a live cluster run.
- **Image catalog signing: build-lineage/CI-provenance recording** — closes
  the second, deeper half of the gap FEATURES.md's Security Posture table
  named explicitly as still open ("Real build-lineage/CI-provenance
  recording (which pipeline/run produced this image)") after the first half
  (`signed_at`/`signed_by`/covering `distro`/`version`/`arch`) closed
  earlier. `CatalogEntry` gains three new optional fields —
  `build_pipeline`, `build_run_id`, `build_commit` — settable via three new
  `fluxvm catalog sign` flags (`--build-pipeline`/`--build-run-id`/
  `--build-commit`) and now covered by `canonical_payload`, the same
  tamper-evidence treatment `distro`/`version`/`arch` got: relabeling any of
  them in `catalog.json` after signing invalidates the signature (new test:
  `verify_rejects_a_relabeled_build_provenance_field`). Read the honesty
  caveat plainly, though — same posture as `signed_by` — this *records* a
  claim asserted by whoever ran `catalog sign`, not an independently
  verified attestation; there is still no cryptographic chain proving the
  named CI system actually produced these bytes (that would need something
  like Sigstore/in-toto, which this project's signing scheme deliberately
  avoids, same reasoning as avoiding a `cosign`/Fulcio/Rekor dependency —
  see this file's own module doc comment). Live-verified against the real
  `fluxvm` binary on the test host: signed an entry with
  `--build-pipeline github-actions/build-images.yml --build-run-id
  987654321 --build-commit <sha>`, confirmed `GET`/`catalog list` reports
  `signature_valid: true`/`signed_by: "release-ci"`, then hand-edited
  `build_run_id` in `catalog.json` and confirmed the same entry flips to
  `signature_valid: false`/`signed_by: null` — the tamper-evidence claim is
  real, not just unit-tested. 3 new catalog tests (round-trip through
  `sign_entry`, the relabel-invalidates-signature test above, and the
  existing sign/verify suite extended to cover the new fields) plus 2 new
  `fluxvm catalog sign` CLI-parsing tests.
- **Cloud Hypervisor backend: real live migration** — `POST
  /v1/vms/{uuid}/migration/start` previously bailed "live migration
  contract v1 supports qemu only" for every non-QEMU backend; Cloud
  Hypervisor now actually migrates. `migration_start` validates the
  destination through the same shared `validate_migration_transport`
  `fluxvm-qemu` already used (moved into `fluxvm-core::backend` so the two
  backends' `tcp:`/`unix:`-only contract can't drift apart), maps
  `MigrationStartRequest` onto `ch-remote send-migration`'s own
  `destination_url=...,downtime_ms=...,memory_mode=precopy|postcopy,
  connections=...` config string, and pre-checks three real Cloud
  Hypervisor constraints up front rather than relaying its raw validation
  error for them (all three verified live): it has no bandwidth-throttle
  knob at all, so `bandwidth_mbps` is rejected outright rather than
  silently ignored; `connections` (its multifd analogue) and a `unix:`
  destination are mutually exclusive; and post-copy mode requires exactly
  one connection. `RuntimeCapabilities`'s migration entry gained a new
  `status_pollable` field (`true` for QEMU, `false` for Cloud Hypervisor)
  and a Cloud Hypervisor entry, so Fabric can tell up front which contract
  it's getting. 9 new tests (5 in `fluxvm-cloud-hypervisor` against a
  scripted fake `ch-remote` logging its full argv, 2 shared-validator
  tests moved with the function, plus the pre-existing QEMU validator
  tests now exercising the shared implementation).

  The single biggest way this differs from QEMU's contract, discovered
  only by testing against real binaries rather than assumed from Cloud
  Hypervisor's own docs: `send-migration` returns as soon as the request
  is *accepted*, not once the transfer finishes. Verified live against a
  real `cloud-hypervisor`/`ch-remote` v53.0 pair by pointing `send-migration`
  at a `unix:` destination nothing was listening on — the call still
  returned success immediately, with the real "Migration failed: ... No
  such file or directory" only ever surfacing seconds later in the VMM's
  own log file. Cloud Hypervisor's API has no status-query or cancellation
  primitive at all for what happens next, so `migration_status`/
  `cancel_migration` deliberately stay qemu-only (with a Cloud
  Hypervisor-specific error explaining why, not the generic "supports qemu
  only" every other unsupported backend gets) rather than inventing a
  status this backend cannot actually report. Also verified live, over
  both `unix:` and `tcp:` destinations on that same real pair: a running
  VM was fully handed off between two separate `cloud-hypervisor`
  processes — the destination's `ch-remote info` came back with the
  migrated config and `"state":"Running"`, and the source process exited
  on its own right after, exactly as Cloud Hypervisor's docs describe. That
  source exit needed no new handling here: this project's existing
  reconcile loop already notices the pid is gone and marks the VM
  `Stopped` (releasing its tap/netns/sandbox policy on this node) the same
  as it would for any other process that exited on its own — which is
  exactly the right outcome for a VM that just left this node for another
  one.
- **Cloud Hypervisor backend: real CPU/memory hotplug** — `POST
  /v1/vms/{uuid}/hotplug/cpu`/`hotplug/memory` previously worked on QEMU
  only ("Cloud Hypervisor/Firecracker backends have no hotplug support in
  this codebase," per this file's own QEMU-hotplug entry below); Firecracker
  still doesn't, but Cloud Hypervisor now does. `build_args` reserves the
  same headroom QEMU already reserves by default (mirrored via two new
  shared `max_vcpus`/`max_memory_mib` helpers so the two backends' default
  formulas can never drift apart) — `--cpus boot=N,max=M` and `--memory
  size=NM,hotplug_size=HM` (Cloud Hypervisor's own headroom parameter is
  *additive*, unlike QEMU's absolute `-m maxmem=`, so `hotplug_size` is
  computed by subtracting `size` back out of the same absolute ceiling QEMU
  would use for an identical request). `hotplug_cpu`/`hotplug_memory` query
  `ch-remote info` for the VM's current live vCPU count/memory size, compute
  the new absolute total, and call `ch-remote resize --cpus`/`--memory` to
  it — `resize` itself takes an absolute target, not a delta, the opposite
  shape from QEMU's own `device_add`-based fill-the-next-free-slot
  mechanism. Grow-only by this crate's own choice (`resize` itself can
  shrink too, auto-offlining vCPUs in the guest) to match the QEMU backend's
  existing no-unplug contract. A memory add must be a whole multiple of
  128MiB, Cloud Hypervisor's own ACPI-hotplug requirement — checked up
  front with a clear message instead of relaying its raw
  "not a valid size" error. 8 new tests against a scripted fake `ch-remote`
  (extending the existing `snapshot_save` fixture pattern with a fake
  `info` JSON response and resize-argv logging) plus 2 build-args tests
  proving the new `max=`/`hotplug_size=` headroom math. Verified live
  end-to-end against a real `cloud-hypervisor v53.0`/`ch-remote v53.0` pair
  on a KVM-capable Linux host — not just unit tests against a fake binary:
  booted with `--cpus boot=1,max=4`/`--memory size=512M,hotplug_size=2048M`,
  resized vCPUs 1→2 and memory 512M→1G→2G→2.5G (`ch-remote info` confirming
  the new live totals each time), confirmed the documented 128MiB-alignment
  and max-headroom rejections fail with Cloud Hypervisor's own real error
  strings, and confirmed `resize --cpus`/`--memory` reject a target beyond
  `max_vcpus`/`size + hotplug_size` exactly as this crate's own pre-checks
  now anticipate before ever shelling out.
- **`fluxvm-agent central`'s fleet-wide `GET /fleet/vms` now names any node
  it couldn't account for, instead of silently omitting it** — the same
  surface-don't-hide fix the single-node `GET /fleet/nodes/{name}/vms`
  route got below, extended to the aggregate it was originally written to
  work around. Previously a node excluded up front for a stale heartbeat,
  or one whose own `GET /v1/vms` call failed partway through (connection
  error, non-2xx response, unparseable body), just disappeared from
  `"items"` with nothing but a server-side `tracing::warn!` the caller
  never saw — a fleet member being down looked identical to it simply
  having no VMs, with no way to tell the two apart from the response
  alone. The response now carries a second field, `"unreachable_nodes"`:
  an array of `{"node": "...", "reason": "..."}` naming every node that
  didn't make it into `"items"` and why (`"unhealthy (stale heartbeat)"`
  for one excluded before it was even queried; a specific connection/
  status/parse error for one that was queried and failed). It's `[]` on
  the ordinary all-healthy path, so an existing caller that only reads
  `"items"` sees no behavior change; one that wants to know whether the
  list it just got is the *whole* fleet's now has a direct answer instead
  of having to cross-reference `GET /fleet/nodes` or grep server logs. 4
  new tests in `fluxvm-agent::central`: all-healthy-and-reachable reports
  an empty `unreachable_nodes`; an unreachable node is named while the
  other node's real VMs still come through; a stale-heartbeat node is
  named without ever being contacted; a node that rejects the call with a
  non-2xx is named with its own error message folded into the reason.
  Docs:
  [docs/operations.md — Distributed node-agent](docs/operations.md#distributed-node-agent),
  `FEATURES.md`'s "`fluxvm-agent`" bullet. Same honest limit as the two
  fleet-registry features below: not re-verified against the real
  two-physically-separate-host rig `scripts/test-fleet-agent.sh`
  exercises — that script is unchanged and wasn't re-run against live
  hardware; verification here is the 4 new unit-level tests plus a real
  (if local) build/test/clippy/fmt pass, not a live-fleet run.
- **`fluxvm-agent central` can now list exactly one node's VMs** —
  `GET /fleet/nodes/{name}/vms`. The only existing way to see what's
  running on a specific node was `GET /fleet/vms`, which aggregates every
  *healthy* node's VMs into one list tagged by node — useful for a
  fleet-wide view, but the wrong tool for the actual question an operator
  has right before (or right after) cordoning a node: "what, specifically,
  is on this one node?" That question needed either grep'ing the
  fleet-wide aggregate client-side (which silently drops a node's VMs
  entirely, with only a server-side `tracing::warn!` the caller never
  sees, if that one node happens to be unreachable — exactly the node an
  operator is most likely asking about mid-maintenance) or bypassing
  `fluxvm-agent` altogether and querying that host's local `fluxctl serve`
  directly (which means already knowing, and having direct network access
  to, that host — the whole point of the fleet registry is not needing
  that). The new route proxies straight to the named node's own
  `GET /v1/vms`, tags each VM with `"node"` the same way the fleet-wide
  list does, and — unlike the fleet-wide list — turns that one node being
  unreachable or erroring into a real `502` naming the node, instead of
  quietly omitting it. Works for any registered node regardless of
  `cordoned`/`healthy` state (an operator checking on a node they just
  cordoned, or one that just went stale, still gets a real answer or a
  real error, never silence). 5 new tests in `fluxvm-agent::central`
  against a real (not mocked) minimal axum server bound to an OS-assigned
  loopback port standing in for the target node's `fluxctl serve` — the
  same shape `fluxvm-container-agent`'s own tests already use for this —
  covering the happy path (VMs returned and correctly tagged with the
  node name), an unknown node name (400, not a panic or an empty list),
  a node that's unreachable (bound-then-dropped listener; 502, not a
  silently empty result), a node whose own `GET /v1/vms` itself errors
  (its status/body is propagated, not swallowed), and a node with zero
  VMs (empty list, not an error). Docs:
  [docs/operations.md — Distributed node-agent](docs/operations.md#distributed-node-agent),
  `FEATURES.md`'s "`fluxvm-agent`" bullet. Same honest limit as the
  cordon feature below: not re-verified against the real
  two-physically-separate-host rig `scripts/test-fleet-agent.sh`
  exercises — that script is unchanged and wasn't re-run against live
  hardware; verification here is the 5 new unit-level tests plus a real
  (if local) Linux build/test/clippy/fmt pass, not a live-fleet run.
- **`fluxvm-agent central` fleet nodes can now be cordoned for planned
  maintenance** — `POST /fleet/nodes/{name}/cordon` and `.../uncordon`.
  Previously the only way to stop new VMs landing on a specific node ahead
  of a reboot/upgrade/decommission was to either stop its `fluxvm-agent
  node` heartbeat client outright and wait out `HEALTHY_WINDOW_SECS` (30s)
  for the central registry to mark it unhealthy — at which point it also
  silently drops out of the fleet-wide `GET /fleet/vms` aggregation and
  `DELETE /fleet/vms/{node}/{id}` still works but the operator has lost
  the node's own reported capacity/VM-count in the meantime — or take the
  whole node offline and lose visibility into it entirely. Neither gives
  a clean "stop scheduling new work here, but keep everything already
  running and keep reporting on it" state, which is the actual maintenance
  workflow a fleet operator needs. New `NodeInfo.cordoned: bool`
  (`#[serde(default)]`, so an existing `fleet-nodes.json` still loads as
  "never cordoned") excludes a node from `pick_best_capacity`'s
  placement candidates regardless of how much free capacity it reports,
  while `GET /fleet/nodes` keeps reporting it (now with a `"cordoned"`
  field) and the fleet-wide `GET /fleet/vms` keeps aggregating its VMs
  exactly as before — cordoning never touches health, capacity reporting,
  or any VM already there. An explicit `POST /fleet/vms {"node": "..."}`
  naming a cordoned node by name still resolves and proxies through
  unchanged — deliberately, matching the same precedent a Kubernetes Pod
  with `spec.nodeName` set already has (it bypasses the scheduler and can
  still land on a cordoned node): cordoning was only ever meant to narrow
  automatic placement's candidate set, never to become a second admission
  check bolted onto every route. A node's own heartbeat (`POST
  /fleet/register`, sent by `fluxvm-agent node` every `--interval-secs`)
  carries no notion of cordoning at all — the node agent has no idea the
  feature exists — so `register`'s handling had to change too: it now
  looks up whether the node already has a `cordoned` flag set before
  overwriting the rest of its `NodeInfo`, instead of blindly re-inserting
  a fresh record (which would have silently un-cordoned every node the
  very next heartbeat, seconds after an operator cordoned it). 9 new unit
  tests in `fluxvm-agent::central`, all against the same pure,
  HTTP-free functions the existing placement tests already use
  (`pick_best_capacity`, plus new `set_cordoned`/`apply_register`/
  `resolve_target` extracted the same way to stay testable without
  standing up a mock node backend): cordoned-node placement exclusion
  even against a node with far more free capacity, the only-registered-
  node-cordoned case, uncordon restoring eligibility, cordoning an
  unregistered name reporting not-found instead of silently no-op'ing,
  a heartbeat preserving an existing cordon while still updating every
  other field, a brand-new node's first-ever heartbeat registering
  uncordoned, and both directions of the explicit-`"node"`-bypasses-
  cordon behavior (a cordoned node targeted by name still resolves; an
  unregistered name still errors). Docs:
  [docs/operations.md — Distributed node-agent](docs/operations.md#distributed-node-agent),
  `FEATURES.md`'s "`fluxvm-agent`" bullet. Not re-verified against the
  real two-physically-separate-host rig `scripts/test-fleet-agent.sh`
  already exercises for the rest of this subsystem — that script is
  unchanged by this commit and wasn't re-run against live hardware; the 9
  new tests are unit-level only, against the same in-process registry
  logic the existing placement tests already cover the same way.
- **`fluxvm catalog` gained CLI parity with the image catalog's REST CRUD** —
  `list`/`add`/`remove`/`rename`/`clone`/`export`/`lock`/`unlock`/`clean`,
  alongside the existing `keygen`/`sign`. The underlying
  `fluxvm_image::catalog` functions (`add_entry`, `remove_entry`,
  `rename_entry`, `clone_entry`, `export_entry`, `set_read_only`,
  `clean_downloads`, `list_with_verification`) already backed all of this
  over REST (`POST/GET/DELETE /v1/images/catalog...`) — the CLI itself had
  never grown past the two offline-signing verbs, so managing a catalog
  without a running `fluxctl serve` (seeding a fresh host before the daemon
  is up, or a script that would rather shell out than depend on an HTTP
  endpoint) had no path at all. Each new subcommand is a thin wrapper
  reading `catalog.path` straight off `--config`/`FLUXVM_CONFIG`, the same
  one-shot-process model `fluxctl pool claim` already uses — works whether
  or not `fluxctl serve` happens to be running against the same
  `state_dir`. `lock`/`unlock` replace the REST route's boolean
  `{"read_only": bool}` body with two verbs, clearer on a command line.
  9 new tests (clap parsing for every new subcommand, including that
  `catalog add` rejects a missing `--source`). Docs:
  [docs/operations.md — Image catalog & signing](docs/operations.md#image-catalog--signing).
- **Warm VM pools now report computed occupancy, not just raw membership** —
  `GET /v1/pools`, `GET /v1/pools/{name}`, `fluxctl pool list`, and
  `fluxctl pool get` previously returned the bare `PoolRecord`: `size` (the
  *target* member count) and `members` (the ids of members currently ready),
  with nothing naming which was which. Telling "fully backfilled" apart
  from "still catching up after a resize or a burst of claims" meant a
  caller had to already know, unprompted, to compare `members.len()`
  against `size` itself — and there was no visibility at all into how
  heavily a pool had actually been used over its lifetime, which is the
  other half of knowing whether it's sized right. New `PoolView`
  (`fluxvm-core::model`), a `#[serde(flatten)]` wrapper around `PoolRecord`
  adding two computed fields — `ready` (`members.len()`) and `pending`
  (`size` minus `ready`, saturating so a pool briefly over target
  mid-shrink reports 0 rather than an underflowed `usize`) — plus a new
  persisted `PoolRecord.claimed_total: u64`, a lifetime counter of
  successful `claim_from_pool` calls, bumped via a new
  `PoolStore::increment_claimed` right after a claim has already fully
  succeeded (member resumed, and tenant-checked when the caller's token
  carries one) — best-effort and fail-open the same way `delete_pool`'s own
  member cleanup is, so a stats-increment failure can never turn an
  already-completed claim into an error for the caller who just received
  their VM. `#[serde(default)]` on the new field so a `pools.json` written
  before this existed still loads cleanly (as 0, the honest "unknown
  history" value). All four pool-returning routes (`create`, `list`, `get`,
  `resize`) and both CLI print sites (`pool list`/`get`, which read
  straight off the same local `VmManager` the server uses, not through
  HTTP) now go through `PoolView` — purely additive, no existing field
  renamed or removed. 9 new tests (4 `fluxvm-core` unit tests on `PoolView`
  covering the ready/pending arithmetic, the saturating-at-target-exceeded
  case, and that the flatten doesn't shadow a persisted field; 2
  `fluxvm-storage` unit tests on `increment_claimed`, including the
  pool-deleted-concurrently no-op case; 1 `fluxvm-api` router test
  asserting `ready`/`pending`/`claimed_total` on both the list and
  by-name routes). Docs: `FEATURES.md`'s "Warm VM pools" bullet.
- **Warm VM pools can now be resized after creation** —
  `POST /v1/pools/{name}/resize` (admin-only, body `{"size": N}`) and
  `fluxctl pool resize <name> --size N`. Previously `PoolSpec::size` was
  fixed for the life of a pool: an operator whose real load outgrew (or
  shrank below) a pool's original size had no way to change it short of
  `DELETE`-ing the pool outright and `POST`-ing a new one from the same
  spec, discarding every still-ready warm member in the process just to
  change one number. New `VmManager::resize_pool` and
  `PoolStore::set_size` (`fluxvm-scheduler`/`fluxvm-storage`). Growing
  only updates the stored target and fires the same background
  `spawn_backfill` `create_pool`/`claim_from_pool` already use — the
  reaper's per-tick top-up is the same backstop for a resize as it is for
  those two, so nothing new was needed there. Shrinking is handled
  synchronously instead: excess ready members are popped and deleted
  immediately, fail-open per member (a single stuck delete is logged and
  skipped, matching `delete_pool`'s own best-effort cleanup) rather than
  left for the next reaper tick — asking for a smaller pool is asking to
  give resources back, and the reaper itself only ever grows a pool
  toward its target, never shrinks it, so an under-trimmed shrink simply
  stays put rather than drifting back up. Both directions serialize
  against the same per-pool `backfill_locks` mutex `backfill_pool` itself
  already uses, so a resize can't race a concurrent reaper-triggered (or
  claim-triggered) backfill into an inconsistent membership count. Tenant
  scoping matches every other name-keyed pool route (`get`/`delete`/
  `claim`): a mismatched tenant's token gets the same 404
  `pool_visible_to` already returns for those. 10 new tests (2
  `fluxvm-storage` unit tests on `set_size`, 4 `fluxvm-scheduler` unit
  tests on `resize_pool` covering zero-size rejection, an unknown pool,
  growing, and shrinking down to and past actual membership, 4
  `fluxvm-api` router tests covering the REST route's tenant scoping,
  admin-only enforcement, and validation). Docs: `docs/api.md`'s pools
  section, `docs/operations.md`'s "Warm VM pools" section (with an
  explicit "Real limits today" noting this has not yet been exercised
  against real hardware the way the rest of that section has been —
  `scripts/test-warm-pool.sh` doesn't cover it), `FEATURES.md`.
- **REST API rate limiting** — `auth.rate_limit_rps`/`auth.rate_limit_burst`
  (opt-in, both must be set together). Closes a real gap: `fluxvm-api`
  had no request-volume limiting at all, in either the network-dataplane
  sense (`[[policy.tenants]]`/per-VM Mbps/PPS limits already exist there)
  or the control-plane sense — a single caller holding one valid token
  could issue unbounded requests with nothing to push back. New
  `fluxvm-api::rate_limit::Limiter`, a small hand-rolled per-key token
  bucket (no new dependency), keyed by the same actor identity the audit
  log already attributes a request to (token name, OIDC subject, mTLS
  cert CN, or `"anonymous-admin"` on an unauthenticated loopback
  deployment) rather than raw connection volume — two callers sharing
  one token share one bucket by design. Runs after auth (so every
  request it sees already carries that identity) and before the
  per-tenant scope guard, with its own explicit bypass for `/healthz`/
  `/readyz` (auth only skips resolving an identity for those two, it
  doesn't stop them reaching the layers below it) so a probe can never
  be starved by a caller's own throttling. A throttled request gets `429` with
  `Retry-After` set. Absent by default: no rate limiting at all,
  byte-for-byte the behavior before this existed. Docs:
  `docs/operations.md`'s "REST API rate limiting" section.
- **AppArmor local-include for `swtpm` on Debian/Ubuntu** —
  `packaging/apparmor/usr.bin.swtpm.fluxvm`. Found by actually driving a
  real `fluxctl create` call with `tpm: true` through the compiled binary
  on a real Ubuntu host (not just the argument-syntax smoke test the
  Secure Boot/vTPM change shipped with): the distro's own `swtpm` package
  ships an AppArmor profile confining it to libvirt's conventional paths,
  with nothing for FluxVM's own `<state_dir>/instances/<id>/` workspace,
  so `spawn_swtpm` fails closed with a permission error on any host
  where that profile enforces (the common case). The snippet extends the
  packaged profile via its own already-present `#include
  <local/usr.bin.swtpm>` hook — Debian/Ubuntu's supported mechanism for
  this, never edits the package-owned file itself. Not live-verified
  end-to-end in this session (installing it edits a host's live security
  policy, deliberately not done here without separate authorization) —
  see `docs/secure-boot-tpm.md`'s "Real limits" for the honest framing
  and the diagnosed-but-unverified distinction.
- **Stronger image catalog signatures** — the Ed25519 signed payload now
  covers `distro`/`version`/`arch` and a new tamper-evident `signed_at`
  timestamp, not just `name`/`source`/`sha256`/`format`. Previously
  `distro`/`version`/`arch` were present on a `CatalogEntry` but excluded
  from what was actually signed, so they could be edited in `catalog.json`
  post-signing (e.g. relabeling `arch` to mislead a platform-matching
  consumer) without invalidating the signature — a real gap, closed here.
  `read_only` stays deliberately unsigned (a mutable operational flag
  toggled via its own REST route, not provenance data). `[[catalog.trusted_signers]]`
  is now a named list (`name`/`public_key`, the same `[[auth.tokens]]`-shaped
  convention this project already uses for labeled credential lists)
  instead of a bare list of base64 keys, so `GET /v1/images/catalog`'s
  new `signed_by` field can report real signer identity — the *name* of
  whichever configured key actually verified the signature, derived
  fresh on every call from which key matched, never trusted from
  anything the entry itself claims about its own signer. **Breaking
  change**: an entry signed before this existed will fail verification
  against the wider payload; re-run `fluxvm catalog sign` for every
  entry after upgrading if `trusted_signers` is configured. Does not
  close the deeper "no real build-lineage/CI-provenance recording" gap —
  see FEATURES.md's Security Posture table for what's still genuinely
  open there. Docs: `docs/operations.md`'s "Image catalog & signing"
  section.
- **Per-tenant aggregate admission quotas** — `[[policy.tenants]]`
  (`tenant`, `max_vcpus_total`, `max_memory_mib_total`, `max_vms_total`),
  summed across every existing VM a tenant already owns plus the incoming
  request, matched against `CreateVmRequest.tenant` (already authoritative
  by the time `fluxvm-scheduler` sees it — resolved by `fluxvm-api` from
  `[[auth.tokens]]`'s own `tenant` field or an OIDC claim). Closes a real
  gap: `[policy]`'s existing fields (`max_vcpus`, `max_memory_mib`, etc.)
  only ever validate one incoming request in isolation, with no way to cap
  how much a tenant accumulates across many VMs over time. New
  `fluxvm-scheduler::validate_tenant_policy`, called from `VmManager::create`
  right after the existing per-request `validate_policy`, only when the
  request has a `tenant` set and at least one `[[policy.tenants]]` entry
  exists — a full `Store::list()` scan is skipped entirely otherwise, so
  hosts that don't use this pay nothing extra per create. The aggregate,
  fleet-wide counterpart to Kairon's own `MachineQuota` CRD (a sibling
  project). 6 new unit tests. Docs: `docs/operations.md`'s "Policy" section.
- **UEFI Secure Boot (QEMU) + emulated vTPM 2.0 (QEMU and Cloud
  Hypervisor)** — `CreateVmRequest.secure_boot`/`.tpm`, with deliberately
  different scope per field: `tpm` works on both backends, `secure_boot`
  is QEMU-only, permanently — not "not implemented yet" on Cloud
  Hypervisor. Cloud Hypervisor's own `--firmware` is a single opaque file
  with no documented separate variable store to enroll Secure Boot keys
  into and no documented enforcement mechanism (confirmed against Cloud
  Hypervisor's own `docs/uefi.md`/Windows-guest docs) — claiming support
  there would be dishonest, not just unimplemented, so it's rejected
  outright. Also fixes a real, independent pre-existing gap:
  `CreateVmRequest.firmware` already existed and Cloud Hypervisor already
  wired it correctly, but the QEMU backend never read it at all despite
  `docs/tiny-windows.md`/three `examples/*.json` setting it on QEMU-backend
  requests — those silently fell back to QEMU's default BIOS. Now wired as
  split code/vars pflash (`-drive if=pflash,...unit=0,readonly=on` +
  `...unit=1` for a per-VM writable `<workspace>/ovmf_vars.fd` copy of a
  new `Config::qemu_ovmf_vars_template`, plus `smm=on`/
  `driver=cfi.pflash01,property=secure,value=on`) — the prerequisite
  Secure Boot itself needs. `tpm: true` spawns a shared `swtpm` sidecar
  (`fluxvm_core::process::spawn_swtpm`, reused by both backends; mirrors
  the existing `virtiofsd` spawn/wait/kill-on-failure pattern, whose
  readiness-poll loop was extracted into `wait_for_socket_ready` for
  reuse) — QEMU wires `-tpmdev emulator` + `-device tpm-crb`; Cloud
  Hypervisor wires its own, simpler `--tpm socket=<path>` (confirmed
  against a real `cloud-hypervisor --help`, v53.0). TPM state persists
  under `<workspace>/tpm/` for the VM's lifetime, independent of the
  sidecar process's own per-launch lifecycle. Both fields are rejected
  outright at `create()` time on a backend that doesn't support them
  (unlike `vfio_devices`/`numa_node`, which those backends silently
  ignore) — a caller believing they got Secure Boot/measured boot when
  they silently didn't is a real, security-relevant footgun. Real unit
  coverage for both backends' `build_args` argument construction; the
  `swtpm`/OVMF-vars-copy process-spawning glue has no dedicated unit test
  of its own (the same pre-existing gap `spawn_virtiofsd_instances` itself
  already had). Docs: [`docs/secure-boot-tpm.md`](docs/secure-boot-tpm.md).
- **QGA: `guest-network-get-interfaces`** — `GET /v1/vms/{uuid}/qga/network-interfaces`
  (read-only, no `admin` role required unlike the other `qga/*` routes)
  returns the guest's own reported interfaces/IPs via the real
  `qemu-guest-agent` protocol. Unlike `guest_ip`, which only ever comes from
  parsing a dnsmasq DHCP lease file (`NetworkSpec::Tap { netns: true }`
  only — `None` for every other network mode, `User`/SLIRP included), this
  works for any network mode the guest agent can reach. Verified against a
  real running VM under `network.mode = "user"` (SLIRP), which has no lease
  file at all: the guest's own real SLIRP-assigned address (`10.0.2.15`)
  came back correctly.
- **QEMU backend: real CPU/memory hotplug** — `POST /v1/vms/{uuid}/hotplug/cpu`
  (`add_vcpus`) and `POST /v1/vms/{uuid}/hotplug/memory` (`add_memory_mib`),
  QEMU-only. CPU hotplug fills unrealized `query-hotpluggable-cpus` slots via
  `device_add` in deterministic `(socket-id, core-id, thread-id)` order;
  memory hotplug attaches a `pc-dimm` backed by a fresh `memory-backend-ram`
  object, rolling the backend object back if the `device_add` fails. Both use
  the hotplug headroom (`-smp maxcpus=`, `-m slots=/maxmem=`) every QEMU VM
  has reserved since `max_vcpus`/`max_memory_mib` were added — this wires up
  the actual `device_add`/`object-add` calls that headroom existed for but
  nothing in this repo previously issued. Verified against a real running VM
  (`query-cpus-fast`/`query-memory-devices` independently confirm the new
  vCPU thread and DIMM). Docs: [`docs/api.md`](docs/api.md).
- **Docs: next-features backlog** — ranked Sentinel / hypervisor / Fabric
  follow-ups after Set 15 + FC/CH parity ([`docs/NEXT-FEATURES.md`](docs/NEXT-FEATURES.md)).
- **Secure Containers Set 15** — directional attachment health for
  `fluxvm_pod_ingress` (`pod_ingress_required` / `pod_ingress_attached` on
  `NativeAttachmentStatus`; aggregate `attached` requires both hooks when
  ingress is pinned); read-only Sentinel Policy Observer
  (`tools/fluxvm-policy-observer`) exporting Pod-policy counters and
  hook/rule pressure on `:9091`. Docs:
  [`docs/secure-containers-set15.md`](docs/secure-containers-set15.md).
- **In-tree KVM FC/CH parity (P0–P2)** — virtio-mmio vsock/balloon/rng with
  `KVM_IRQFD`; auto `virtio_mmio.device=` cmdline; token-bucket net/blk
  rate limits; optional vhost-net open; ACPI RSDP/XSDT/FADT/MADT + PVH
  `rsdp_paddr`; jailer (`--jailer` / `FLUXVM_JAILER`); PCI ECAM (`--pci`);
  `FLUXKVM1` snapshot v2 (all vCPUs). P3 stubs for virtio-fs / migration /
  hotplug. Boot hang past `init_zbud` resolved; guests mount `vda` and reach
  `/sbin/init`. Docs: [`crates/fluxvm-hypervisor/README.md`](crates/fluxvm-hypervisor/README.md),
  [`docs/agent-sandbox-gaps.md`](docs/agent-sandbox-gaps.md),
  [`docs/kvm-density.md`](docs/kvm-density.md).
- **Secure Containers Set 5** — authenticated VSOCK stdio streaming on port
  17779 (lifecycle stays on 17778); guest pipes for non-TTY I/O; real guest
  PTY for `terminal=true` init/exec with `ResizePty`/`CloseIO`; output drain
  before TaskExit/Wait/Delete; legacy virtiofs stdio via
  `FLUXVM_CONTAINER_STREAMING_STDIO=0`; `scripts/e2e-secure-containers-tty.sh`.
  Docs: [docs/secure-containers.md](docs/secure-containers.md),
  [docs/secure-containers-set5.md](docs/secure-containers-set5.md).
- **Secure Containers Set 4** — Pod-UID-scoped write-through kubelet `volumes/` /
  `volume-subpaths/` virtiofs exports with bind-source rewrite; guest OCI
  security (read-only rootfs, masked/RO paths, device nodes, sysctls,
  libseccomp syscall-name rules fail-closed); mount rollback on create failure;
  `scripts/e2e-secure-containers-volume.sh`. Docs:
  [docs/secure-containers.md](docs/secure-containers.md),
  [docs/secure-containers-set4.md](docs/secure-containers-set4.md).
- **Secure Containers Set 3** — containerd task lifecycle events (create/start/
  exec/pause/resume/exit/delete) with async Wait watchers and exit
  de-duplication; definitive delete metadata; init/exec process separation;
  retry-safe staging cleanup; guest OCI process hardening (supplementary GIDs,
  umask, rlimits, `noNewPrivileges`, capability sets). Docs:
  [docs/secure-containers.md](docs/secure-containers.md),
  [docs/secure-containers-set3.md](docs/secure-containers-set3.md).
- **Secure Containers Set 2** — CNI L2 Pod-IP path (QEMU TAP on the prepared
  host bridge when a CRI netns is present; `FLUXVM_CONTAINER_CNI=0` disables),
  guest cgroup-v2 resource limits/stats/pids/update + sandbox resource config,
  shim `Stats`/`Update`/`Pids` wiring, VM shape from resource hints. Docs:
  [docs/secure-containers.md](docs/secure-containers.md).
- **Secure Containers (containerd runtime-v2)** — developer-preview foundation:
  `fluxvm-container-protocol` / `fluxvm-container-agent` / `fluxvm-container-client` /
  `fluxvm-containerd-shim` (`containerd-shim-fluxvm-v2`, runtime
  `io.containerd.fluxvm.v2`); virtiofs Pod share + VSOCK lifecycle on :17778;
  `deploy/containerd/`, install/test/e2e scripts, CI workflow
  `.github/workflows/secure-containers.yml`. Docs:
  [docs/secure-containers.md](docs/secure-containers.md). QEMU-only; hostPath
  hotplug and broader CNI/OCI namespace parity remain follow-up gates
  (Sets 4–5 cover Pod-UID volumes and VSOCK stdio/TTY).
- **Service Fabric full mesh datapath (Fabric-side)** — remote backends merge into
  existing Maglev `/v1/network/services` upserts (lifecycle v2: weighted drain +
  optional VIP match; no new FluxVM tunnel APIs; Geneve/VXLAN still N/A). See
  Fabric `service-lb::remote_backend`.
- **Service Fabric gen8 connect** — cgroup/connect6 + Maglev affinity parity with TC
  (`fluxvm_fct4`/`fct6`); `cgroup_connect` attaches both v4 and v6; program generation **8**
  (schema 4 unchanged).
- **Service Fabric map-tier ELFs** — `-DFLUXVM_MAP_TIER=S|M|L` objects
  (`fluxvm_service*_tier_{S,M,L}.bpf.o`); `map_tier` selects loader path + catalog limits.
- **Service Fabric SLO harness** — `scripts/test-service-fabric-slo.sh` + optional
  `SLO_VIP_P99_MS` / `SLO_PRESSURE_IDLE` / `SLO_REQUIRE_CHANNELS` / `SLO_CI_SHAPE` gates.
- **Service Fabric universal CI SLO defaults** — `SLO_CI=1` applies VIP p99 /
  pressure / EDT fairness / HA failover RTT / Mpps floors; RSS under-load PPS via
  `scripts/test-service-fabric-rss.sh` (`SLO_RSS_PPS_MIN`, soft-skip without VIP).
- **Service Fabric lab Mpps / CPU ceilings** — `SLO_LAB=1` /
  `scripts/test-service-fabric-lab.sh` raises connect Mpps floor to `0.05`, adds
  packet Mpps (`SLO_PKT_MPPS_MIN=0.10`) + fluxvm CPU ceiling (`SLO_CPU_MAX_PERCENT=85`)
  during storm; CI floor unchanged at `0.01`.
- **Remote ipcache ingest** — `POST/DELETE /v1/network/ipcache/remote` for Fabric
  ClusterMesh-like identity fan-out (local VM rows preserved).
- **Service Fabric gen7 ops tranche** — opt-in cgroup/connect4 (`fluxvm_service_connect.bpf.o`),
  map pressure controller (`POST /v1/network/services/pressure/reconcile`), XDP
  native→generic attach + ethtool offload/channels in `services/status`, perf lab
  `scripts/test-service-fabric-perf.sh`; program generation **7** (schema 4 unchanged).
- **Service Fabric v6** — identity/L7 service policy maps (`fluxvm_spol`/`sid4`/`sid6`),
  Envoy transparent-proxy redirect contract, HA mutation queue drain (`fluxvm_haq`);
  ABI stays schema **4**, program generation **6**. See `docs/service-fabric-v6-phase6.md`.
- **Windows Kryton golden path** — sibling [Kryton](https://github.com/zyvorai/kryton)
  builds sysprepped qcow2; `scripts/prepare-windows-golden.sh` installs under
  `/var/lib/fluxvm/images/`; docs [`windows-golden.md`](docs/windows-golden.md) /
  [`tiny-windows.md`](docs/tiny-windows.md); examples `build-image-kryton-golden.json`,
  Tiny11 QGA/TAP; gated smokes accept `KRYTON_WINDOWS_IMAGE`.
- **In-tree KVM memory snapshots (Phase 3c)** — paused `FLUXKVM1` mmap dump +
  GPRs/sregs; restore via control API. Lab-only (not Firecracker-compatible).
  Smoke: `scripts/test-kvm-snapshot-smoke.sh`.
- **Cilium agent CEP identity (Phase 2b)** — when `mode=cilium`, enrich
  CiliumEndpoint views from agent HTTP (`identity_source=cilium-agent`); still
  never writes Cilium private maps.
- **Concurrent density bench** — `scripts/bench-density.sh` (parallel keep-alive
  creates + p50/p95).
- **MicroVM Prometheus histograms** — create→Scheduled / schedule→Running /
  create→Running on `MICROVM_METRICS_ADDR` (default `127.0.0.1:9108`).

### Changed
- **MicroVM dual-run hardening** — shadow Pods request `10m`/`32Mi` (not guest
  vCPU/RAM); converted MicroVMs annotate
  `microvm.fluxvm.zyvor.io/driven-by=fluxvm-kube` so the node agent skips
  `POST /v1/vms`; deploy controller leaves `--convert` off (opt-in). Policy
  gates: `scripts/test-microvm-policy.py`.
- **GuestImage Ready** — node reconciler marks Ready when `spec.source` is a
  host file; MicroVM `spec.image` can resolve a same-namespace GuestImage name
  (still no CDI pull). Docs/tutorials: [docs/tutorials/microvm/05-guestimage.md](docs/tutorials/microvm/05-guestimage.md).
- **Lab performance publish** — `scripts/bench-microvm.sh` + refreshed
  [docs/benchmarks/README.md](docs/benchmarks/README.md) (2026-09-08 sandbox
  avg_create **5444** ms; MicroVM p50_running **2736** ms).
- **MicroVM production deploy path** — `deploy-remote` installs
  `fluxvm-microvm`/`fluxvm-kube`; DaemonSet `FLUXVM_TOKEN` from Secret;
  `publish-image.yml` for GHCR; CI MicroVM gates; dataplane e2e uses bearer
  auth; Job/Pool in k8s smoke; GuestImage/Pool printer columns.
- **rustls CryptoProvider** — `fluxvm-microvm` / `fluxvm-kube` install `ring`
  before kube TLS clients (rustls 0.23).

### Added
- **MicroVM** (`fluxvm-microvm`) — Kubernetes-native disposable compute without
  KubeVirt: `MicroVM` / `MicroVMJob` / `MicroVMPool` / `GuestImage` on
  `microvm.fluxvm.zyvor.io`, shadow-Pod capacity tickets, cluster controller +
  node agent against local `fluxctl serve`, optional `DisposableVm` → `MicroVM`
  conversion. Docs: [docs/microvm.md](docs/microvm.md). Manifests:
  `deploy/k8s/microvm/`. Tests: `cargo test -p fluxvm-microvm` /
  `scripts/test-microvm.sh`. (Formerly internal aether design.)
- Hubble-style **packet flow** renderer: hop path (guest → tap → tc/eBPF →
  uplink → peer), `--output color|plain|json`, `fluxctl hubble flow` detailed
  view, `/v1/network/hubble/flows/text`, and a Colorful/Normal Hubble-lite UI
  ([docs/packet-flow.md](docs/packet-flow.md)).
- DevOps pack paired with Fabric: probe contract
  (`docs/contracts/fabric-fluxvm-readyz.json`), `scripts/devops-gate.sh`,
  `scripts/upgrade-snapshot.sh` for N→N+1 state_dir snapshots, kustomize
  wrapper `deploy/k8s/gitops`, CI workflow `devops-gates.yml`, and
  [docs/DEVOPS.md](docs/DEVOPS.md).
- **Four-track production** — OIDC already shipped; mTLS header identity
  (`X-Client-Cert-*` when `[tls].client_ca` set); CiliumEndpoint views +
  Hubble-lite UI/flows; Cloud Hypervisor `qga.enabled` serial socket;
  in-tree KVM `FLUXVM_KVM_LOCK_MEM=1` (MAP_POPULATE+mlock).
- **OIDC JWT validation** — `auth.oidc_issuer` + `auth.oidc_audience` enable
  discovery/JWKS bearer validation alongside `[[auth.tokens]]` (role/tenant claims).
- **API TLS / mTLS** — optional `[tls]` cert/key; `tls.client_ca` requires client certs.
### Added
- **In-tree KVM virtio-blk (Phase-2 start)** — attach `cfg.disk` / rootfs as
  virtio-mmio block at `0xFEB00200` with sector R/W; cmdline advertises both
  MMIO slots.
- **In-tree KVM linux-loader** — bzImage/ELF load via `linux-loader`, zero-page
  `boot_params` (cmdline/initrd/e820), RSI set for 64-bit boot protocol;
  raw-dump fallback if parse fails.
- **In-tree KVM CPUID + boot smoke** — `KVM_SET_CPUID2` so Linux can run;
  `--kernel`/`--disk` use `from_boot_config`;
  `scripts/test-kvm-linux-boot-smoke.sh` checks for `Linux version` on serial.
- **In-tree KVM root mount** — Firecracker-style e820, MP table, CMOS RTC,
  PIT2, virtio IRQ pulse; lab reaches `EXT4-fs (vda)` / `VFS: Mounted root`.
- **In-tree KVM userspace** — do not stop the VMM at root mount; smoke uses
  a ttyS0 probe init and passes on `FLUXVM_USERSPACE_OK` /
  `FLUXVM_PROMPT_READY`.
- **In-tree KVM serial console** — 16550 RX queue, IIR/LSR, COM1 IRQ 4 pulse
  for interactive UART; smoke injects `/userspace-probe.sh` onto a temp rootfs.
- **In-tree KVM serial stdin** — host stdin → UART RX; `FLUXVM_SERIAL_INJECT`
  one-shot after userspace; smoke checks `FLUXVM_STDIN_OK:ping`.
- **In-tree KVM pause/resume** — park vCPU (no `KVM_RUN` while paused);
  `scripts/test-kvm-pause-smoke.sh`. Memory snapshots remain Firecracker-only.
- **Lab verify scripts** — `scripts/test-lab-four-tracks-e2e.sh`,
  `scripts/test-lab-regression.sh`, `scripts/test-lab-verify.sh` for post-deploy
  four-track + regression gates on a KVM host (also runs devops units, live
  `devops-gate`, and `upgrade-snapshot`; stdin closed for SSH-safe serial smokes).
- **DevOps gate TLS** — `scripts/devops-gate.sh` uses `curl -k` and auto-picks
  Fabric HTTPS then HTTP when `FABRIC_URL` is unset.
- **Sandbox bench image paths** — `scripts/bench-sandbox.sh` honors `IMAGE` /
  `FLUXVM_BENCH_IMAGE` with lab fallbacks (`bionic-fabric-rootfs.ext4`, etc.).
- **CH Windows boot (Phase-1)** — `hyperv: true` → `kvm_hyperv=on`;
  `examples/windows-ch.json`; CH QGA host path via serial socket
  ([ch-windows-qga.md](docs/ch-windows-qga.md)); named virtio-serial remains QEMU-only.
- **Density roadmap** — [ROADMAP-DENSITY.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/ROADMAP-DENSITY.md): KVM boot +
  pause + lock-mem Done; CEP-*shaped* Hubble-lite Done; real Cilium-agent CEP
  and kvm memory snapshots stay Not started / FC-only.
- **Project production baseline** — `SECURITY.md`, `CONTRIBUTING.md`,
  `Makefile`, whole-stack [docs/PRODUCTION.md](docs/PRODUCTION.md),
  `/readyz` (HTTP 503 when not ready), VM `tenant` + `GET /v1/vms?tenant=`,
  token `tenant` (authoritative create + scoped list/get/mutate),
  `scripts/release-checklist.sh`.
- **Production dataplane** — FQDN→IPv4/IPv6 resolve at apply, FluxVM ipcache,
  `GET /v1/network/health|/ipcache`, `POST /v1/network/refresh-dns`,
  `fluxvm dataplane health|ipcache|refresh-dns`, prod TOML + runbook
  ([docs/production-dataplane.md](docs/production-dataplane.md)).
  Tests: `scripts/test-production-dataplane.py`,
  `scripts/test-production-dataplane-e2e.sh`.
- **Network policy (Fabric v4)** — CNP compiler (`toCIDR`,
  `toCIDRSet`, `toEntities`, `toFQDNs`, `toPorts` ranges/named ports, deny,
  `enableDefaultDeny`, `auditMode`), reserved identities, `fluxvm_gid`
  updates, conntrack learn/hit, `fluxvm cnp` / `fluxctl identity` /
  `fluxctl observe`, REST `/v1/network/cnp`, `/v1/network/identities`,
  `/v1/network/observe`.
  Docs: [docs/network-policy.md](docs/network-policy.md).
  Tutorials: [docs/tutorials/network-policy/](docs/tutorials/network-policy/README.md).
  Tests: `scripts/test-network-policy.py`;
  e2e via `scripts/test-security-groups-e2e.sh`,
  `scripts/test-production-dataplane-e2e.sh`.
- **Security groups** — label identities for the VM-edge
  dataplane. Named groups with `key=value` labels allocate a stable
  identity in the `0x10000+` range; VM policy `groups` / `labels` select
  membership; allow + deny CIDRs merge into the TC maps. REST
  `/v1/network/groups` and `/v1/vms/{id}/network/effective`, CLI
  `fluxvm group`. BPF `fluxvm_gid`, `fluxvm_ct`, `fluxvm_deny4/6`,
  ICMP passthrough, `icmp/0` L4 rules.
  Docs: [docs/network-groups.md](docs/network-groups.md).
  Tests: `scripts/test-security-groups.py`,
  `scripts/test-security-groups-e2e.sh`.

- **Fleet agent hardening** — bearer auth (`--token`), optional TLS (`--tls-cert`/`--tls-key`), persisted `fleet-nodes.json`, residual CPU/memory placement.
- **Kubernetes CRD** — `tap`/`macvtap` fields (`bridge`, `parent`, `netns`, …); optional `spec.node` + `fluxvm-kube --enable-placement`; DaemonSet packaging documented; CI container image build.
- **Security boundary** — fail-closed auth off-loopback, JSON audit logs (`fluxvm_audit`), `allowed_network_modes` / `allow_extra_args` policy, per-token VM/memory quotas, seccomp-bpf (Linux), AppArmor profile, UDS `0o600`, optional cosign catalog verify.
- **Network** — netns NAT via nftables, real IPAM (`ipam.json`), egress allowlist wired to dataplane, auto L7 redirect when proxy listen is set.
- **Snapshots** — QEMU QMP `savevm` + Cloud Hypervisor `ch-remote snapshot`; `POST /v1/vms/{id}/snapshot`.
- **Sandbox** — `fluxvm_engine = "kvm"` (no Firecracker child), multi-port proxy defaults, native TC/eBPF dataplane (`legacy`/`ebpf`/`cilium`, default nftables), bench script + docs.
- **eBPF / Cilium / Network Fabric v1** — TC L3+L4 allowlists, per-VM policy API (`/v1/vms/{id}/network/{policy,stats,flows}`), optional XDP node guard, flows/stats maps; modes `legacy`/`ebpf`/`cilium` (default nftables); docs: [docs/network-fabric.md](docs/network-fabric.md), [docs/ebpf-cilium.md](docs/ebpf-cilium.md).
- **Network Fabric v2** — Mbps/PPS egress limits, fail-closed live policy reconfigure, `GET /v1/vms/{id}/network/status`, native attach without known guest IP, `scripts/validate-network-fabric.sh`.
- **Network Fabric v3 GA** — IPv4/IPv6 TC+XDP policy, schema versioning + policy fingerprints, TC/XDP program-ID ownership, pre-attach map config, orphan pin reconcile, NDJSON flow exporter (`scripts/export_network_flows.py`).
- **Windows** — `unattend_path` / `sysprep` on `build-image` `windows{}`.
- **QEMU placement** — optional `numa_node`, `cpuset`, `hugepages`, `vfio_devices` on create.
- Richer Prometheus metrics (auth/egress denies, create/start latency).

### Fixed
- **TLS / mTLS serve** — install rustls `ring` CryptoProvider before binding so
  `[tls]` / `client_ca` no longer panic on rustls 0.23 feature detection.
- **CH QGA gate** — allow `qga.enabled` on `cloud-hypervisor` (serial socket),
  not only QEMU virtio-serial.
- **eBPF smoke** — `scripts/test-ebpf-smoke.sh` uses dual netns and one persistent
  `ip netns exec` session so policy/XDP checks work on hosts where same-netns
  `ping -I` fails and `/sys` remounts drop bpffs pins across separate execs.

### Changed
- Docs/README refreshed for Network Fabric **schema v4** (groups, CNP, observe,
  health/ipcache/FQDN refresh, production runbook, tutorials) while keeping
  historical v1–v3 notes; architecture, L4/IPv6/rate limits, REST status/schema,
  XDP, `LimitMEMLOCK`, dual-netns smoke/e2e, and vs-traditional comparison remain.
- Docs/tutorials for project production: `/readyz`, token/VM `tenant`,
  [docs/tutorials/production/](docs/tutorials/production/README.md),
  auth exceptions, and links from [PRODUCTION.md](docs/PRODUCTION.md).
- **Network Fabric v3 GA ship** — `configs/network-fabric-ga.toml` +
  `scripts/enable-network-fabric-ga.sh`; `required=true` fail-closes only when a
  host-visible VM edge exists (user NAT / `mode=none` soft-skip).

## 0.3.0

### Added
- **Windows offline customize** — a `windows{}` block on `build-image` (RDP/WinRM/firewall/scripts + Zyvor GuestKit agent inject), via GuestKit registry plans and `inject_windows_agent` (needs host `libhivex`/`hivex-devel` and guestkit's `registry-write` + `agent` features). Linux-only fields (`packages`, `commands`, `enable_services`, `ssh_key`, top-level `hostname`) can't be combined with it.
- **Live QGA control** — QEMU virtio-serial guest-agent CLI/REST for PowerShell and firewall rules after boot: `fluxctl qga ping|powershell|exec|firewall-open|firewall-close`, mirrored at `POST /v1/vms/{id}/qga/ping|exec|firewall/open|firewall/close`.
- Gated offline smoke test: `scripts/test-windows-customize.sh`.
- Client presentation decks (`docs/client-presentations/`).

## 0.2.0

### Added
- **VNC** for every QEMU-backed VM via a unix socket — no port allocation.
- **Interactive console/shell** — `GET /v1/vms/{id}/console` (WebSocket) and the guest agent's `OpenShell` vsock op for a real PTY.
- **File transfer** — `PutFile`/`GetFile` guest-agent vsock ops (`POST /v1/vms/{id}/agent/{put,get}-file`).
- **virtiofs shared folders** (QEMU backend).
- **True suspend-to-disk resume** (`-loadvm`) and a virtio-scsi controller.
- **Static-IP netns mode** — the guest gets a real DHCP-leased IP, with deterministic address reservation.
- **`GET /v1/vms/{id}/cpuset`**.
- **Kubernetes DaemonSet packaging** (`fluxvm-kube`).
- Catalog: read-only flag and orphaned-download cleanup.
- Cross-distro CI job, build-image tutorials, and a real-hardware boot smoke test.
- Multiple hypervisor backends: `fluxvm-hypervisor`, `fluxvm-cloud-hypervisor`, `fluxvm-firecracker` (alongside the existing QEMU backend).

### Changed
- **Image customization now goes through GuestKit** instead of virt-customize/libguestfs.
- Renamed Ephemera to FluxVM; added an agent-sandbox track.
- `KillMode=process` on the systemd unit, so a daemon restart/upgrade no longer SIGTERMs every running VM's QEMU process.

### Fixed
- CPU/memory hotplug (no reserved PCIe root port slots) and NIC hotplug (missing `bridge.conf`) — hotplug now actually attaches.
- Usermode-network hostfwd bound to `127.0.0.1` instead of `0.0.0.0`.
- Guest agent `OpenShell`: isolated into a double-forked process, never reaped its own shell child, fixed `EPERM` on `TIOCSCTTY`, added `PrivateTmp` for disk provisioning.
- Dockerfile build failure (stale Rust pin, missing `--locked`).
- `-nodefaults` was dropping the implicit VGA card — added explicit `-vga std`.
- `ephemera-image` (now the image crate) mounts guest fstab entries shallowest-first.
- systemd: grant `CAP_SYS_CHROOT` for GuestKit's image-customization chroot, `CAP_SYS_ADMIN` and a writable `/var/lock` for disk provisioning.
- systemd: `/sys/fs/cgroup/fluxvm.slice` creation failed with `Permission denied` despite running as root — the unit's capability set didn't include `CAP_DAC_OVERRIDE`, so root's usual DAC bypass against the cgroupfs's `dr-xr-xr-x` mode didn't apply. Found live: every VM start/restart since a host reboot left `VmRecord.cgroup_path` null, breaking memory limit/usage and any other cgroup-based resource control.
- systemd: `RuntimeDirectory=fluxvm`/`StateDirectory=fluxvm` replace a plain `ExecStartPre mkdir` for `/run/fluxvm` — the old approach raced ProtectSystem's namespace setup and failed with `226/NAMESPACE` on every fresh boot (`/run` is a tmpfs, wiped every reboot).
- cloud-init: `write_files` support in `CloudInitSpec`.
- Test fixtures: added `shared_folders`/`virtiofsd_pids` to the storage test fixture.
- Fixed the pacman branch of the GuestKit package install and hardened its regression test.

## 0.1.0

- Initial release.
