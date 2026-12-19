# FluxVM + Kairon + Veyron on one Linux host

This page puts the three products on **one Linux server**, in order, and tells you how to check each step. FluxVM runs
the virtual machines. Kairon is the Kubernetes layer that manages them as `Machine` resources. Veyron is the web
console and API in front of Kairon.

```
 you ──▶ Veyron (console + API, port 5151 or 30151)
              │  Kubernetes API (Machine resources)
              ▼
         Kairon controller + kairon-node  (k3s, namespace kairon-system)
              │  REST, http://127.0.0.1:7788 (bearer token if FluxVM has auth)
              ▼
         FluxVM daemon (systemd, port 7788)  ──▶  QEMU/KVM guests
```

Only `kairon-node` calls FluxVM. Veyron never talks to FluxVM directly.

Every command here marked **verified** was run word for word on a fresh Ubuntu 24.04 VM (4 vCPU, 10 GB RAM, 60 GB disk,
nested KVM) and the result is in the clean-room log. Everything else is marked **not verified**.

## Versions

| Product | Version to use | Where it comes from | Note |
|---|---|---|---|
| FluxVM | **0.4.36** | GitHub release `zyvorai/zyvor-fluxvm` (x86_64 and aarch64 tarballs) | `user` and `token` commands need 0.4.36 or newer; 0.4.35 does not have them |
| Kairon | **0.10.14** (0.10.12 works only without FluxVM auth) | GitHub release `zyvorai/zyvor-kairon`, `kaironctl` binary with the chart embedded | 0.10.12 cannot authenticate to FluxVM (see below); 0.10.13 and newer can; 0.10.14 also makes `install --wait` wait for the node agent |
| Veyron | **0.7.0** | GitHub release `zyvorai/veyron`, binary `veyron-linux-amd64` | The container image `ghcr.io/zyvorai/veyron` is private; use the binary |
| k3s | tested with v1.37.4 | `get.k3s.io` | "Tested with", not a minimum |

### The one decision: does FluxVM require a login?

FluxVM requires a bearer token on **every** request once it has any `[[auth.tokens]]`, `[[auth.users]]` (Studio
sign-in) or OIDC entry, including requests from `127.0.0.1`. Kairon 0.10.12 does not send one.

| You want | FluxVM auth | Kairon | Works? |
|---|---|---|---|
| Kairon + Veyron, no Studio sign-in, host not exposed | off (default, loopback only) | 0.10.12 or newer | **verified** |
| Studio sign-in and Kairon on the same FluxVM | on | **0.10.13 or newer** (`fluxvm.tokenSecretName`) | **verified** (token auth: see section 3) |
| Studio sign-in with Kairon 0.10.12 | on | 0.10.12 | **does not work**: every Kairon call gets `401`, Machines go to `Error`, and `kaironctl doctor` still says all OK |

If you see Machines in `Error` with `fluxvm GET /v1/vms?name=...: HTTP 401` in
`kubectl -n kairon-system logs ds/kairon-node`, this is the cause.

## Requirements

- One x86_64 Linux server with `/dev/kvm` (a VM with nested virtualization works). Ubuntu 24.04 was tested. 4 vCPU,
  8 GB RAM and 40 GB disk is the smallest that was run; each guest needs its own RAM and disk on top.
- Root (sudo) and outbound internet for the installs.
- Ports used on the host: 7788 (FluxVM, loopback), 6443 (k3s API), 8090 (kairon-node), 5151 (Veyron binary) or 30151
  (Veyron in a cluster), 31653 (Kairon UI, if enabled).

## 1. Install FluxVM

**Verified** on a fresh Ubuntu 24.04 VM with FluxVM 0.4.36 and the installer from `main`: no manual fixes were needed
(the installer ran `apt-get install` for QEMU, copied the 19 eBPF objects, and fetched and checksum-verified the Debian
13 image). On an installer older than `main` see [Install FluxVM](install.md) for the extra steps it needed.

```bash
sudo apt-get update
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh \
  | sudo bash -s -- --service --yes --version 0.4.36
sudo fluxctl --config /etc/fluxvm.toml doctor
curl -s http://127.0.0.1:7788/readyz
```

`/readyz` must say `"ok":true`. If it does not, read `doctor`: each failure prints its fix. Then get a guest image and
start one VM to prove KVM works:

```bash
sudo mkdir -p /var/lib/fluxvm/images
sudo curl -fL -o /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 \
  https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2
sudo env HOME=$HOME fluxctl --config /etc/fluxvm.toml run \
  /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 --name first -l guide -- uname -a
```

A guest has **no outbound internet** by default (egress mode `loopback`). Open it per VM when the guest needs
packages: see [the egress default](install.md#your-first-vm-and-the-egress-default).

## 2. Install k3s

**Verified.**

```bash
curl -sfL https://get.k3s.io | INSTALL_K3S_EXEC="--disable traefik" sh -
sudo k3s kubectl get nodes          # Ready within about 30 seconds
```

The kubeconfig is root-only, so every `kubectl` and `kaironctl` below runs as
`sudo env KUBECONFIG=/etc/rancher/k3s/k3s.yaml ...`.

## 3. Install Kairon

**Verified with kaironctl 0.10.12, 0.10.13 and 0.10.14.**

```bash
V=v0.10.14      # v0.10.12 also works if FluxVM auth stays off
curl -fsSL -o kaironctl https://github.com/zyvorai/zyvor-kairon/releases/download/$V/kaironctl-linux-amd64
curl -fsSL -o SHA256SUMS  https://github.com/zyvorai/zyvor-kairon/releases/download/$V/SHA256SUMS
grep kaironctl-linux-amd64 SHA256SUMS | sed 's/kaironctl-linux-amd64/kaironctl/' | sha256sum -c -
sudo install -m 755 kaironctl /usr/local/bin/kaironctl

K="sudo env KUBECONFIG=/etc/rancher/k3s/k3s.yaml"
$K kubectl create namespace kairon-system
sudo install -d -o 65532 -g 65532 /var/lib/kairon-node/image-cache     # kairon-node runs as UID 65532
$K kubectl label node "$(hostname)" kairon.zyvor.dev/capable=true
$K kaironctl install --set node.imageCacheDir=/var/lib/kairon-node/image-cache --wait --timeout 8m
$K kaironctl doctor                  # all green: controller and node ready
$K kaironctl selftest --profile quick   # boots a tiny VM through the whole stack
```

Expected: controller and node Running in about 95 seconds; `doctor` 8 ok, 0 warnings, 0 failures; `selftest`
control-plane, boot and power pass (the console-log check is skipped without the dashboard).

### If FluxVM has authentication on (Kairon 0.10.13 or newer): **verified**

Make a token, keep it in a Secret, and tell the chart to use it. Do this **before** turning FluxVM auth on for
everything else, and use a `role = "admin"` token (Kairon creates and deletes VMs).

```bash
sudo fluxctl --config /etc/fluxvm.toml token create kairon --role admin \
  --kube-secret kairon-system/fluxvm-token > /dev/null
sudo systemctl restart fluxvm        # the daemon reads tokens only at start
$K kaironctl install --set fluxvm.tokenSecretName=fluxvm-token \
  --set node.imageCacheDir=/var/lib/kairon-node/image-cache --wait --timeout 8m
# already installed without the token? upgrade in place:
$K kaironctl upgrade --reuse-values --set fluxvm.tokenSecretName=fluxvm-token --wait --timeout 8m
$K kubectl -n kairon-system logs ds/kairon-node | grep "FluxVM authentication"   # names the token file, never the token
```

In the clean room, anonymous requests to FluxVM then returned `401`, the node logged the token file, and
`kaironctl selftest --profile quick` passed control-plane, boot and power. `kaironctl doctor` shows one warning
(`KAIRON_UI_URL is not set`) until you deploy the dashboard; it is not a fault.

See Kairon's [FluxVM authentication guide](https://github.com/zyvorai/zyvor-kairon/blob/main/docs/guides/fluxvm-authentication.md).

## 4. Install Veyron

**Verified** with the release binary.

```bash
curl -fsSL -o veyron https://github.com/zyvorai/veyron/releases/download/v0.7.0/veyron-linux-amd64
curl -fsSL -o SHA256SUMS https://github.com/zyvorai/veyron/releases/download/v0.7.0/SHA256SUMS
grep veyron-linux-amd64 SHA256SUMS | sed 's/veyron-linux-amd64/veyron/' | sha256sum -c -
sudo install -m 755 veyron /usr/local/bin/veyron

sudo sh -c 'umask 077; mkdir -p /root/veyron; cd /root/veyron
  openssl rand -hex 24 > api-key; openssl rand -hex 32 > jwt
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=localhost -keyout tls.key -out tls.crt 2>/dev/null'
sudo sh -c 'cd /root/veyron; export KUBECONFIG=/etc/rancher/k3s/k3s.yaml \
  VEYRON_API_KEY=$(cat api-key) VEYRON_JWT_SECRET=$(cat jwt) VEYRON_JWT_ISSUER=veyron
  nohup veyron api-serve --host 127.0.0.1 --port 5151 --tls --tls-cert tls.crt --tls-key tls.key \
    > serve.log 2>&1 < /dev/null &'
```

The API key is the console password for the `admin` user and stays in `/root/veyron/api-key`; read it from there and do
not paste it into a shell history. The certificate is self-signed, so a browser shows a warning.

Check it:

```bash
sudo sh -c 'K=$(cat /root/veyron/api-key); curl -sk -H "Authorization: Bearer $K" https://127.0.0.1:5151/api/v1/health'
```

You should see `"status":"healthy"`. Note that `/healthz` answers `401` without a key. The log line
`VM backend: kairon` shows Veyron found Kairon. Run under systemd, in a cluster, or with the AI assistant: see
[Veyron's install page](https://github.com/zyvorai/veyron/blob/main/docs/install.md) (those paths were **not verified**
here).

## 5. Verification checklist

| # | Check | Command | Expect |
|---|---|---|---|
| 1 | FluxVM ready | `curl -s http://127.0.0.1:7788/readyz` | `"ok":true` |
| 2 | FluxVM sees KVM | `sudo fluxctl --config /etc/fluxvm.toml doctor` | no red lines |
| 3 | k3s up | `sudo k3s kubectl get nodes` | `Ready` |
| 4 | Kairon healthy | `kaironctl doctor` | 0 failures |
| 5 | End to end | `kaironctl selftest --profile quick` | boot and power pass |
| 6 | Veyron up | health call above | `healthy` |
| 7 | Nothing in `Error` | `kubectl get machines -A` | no `Error` phase |

## What is proven and what is not

| Part | Status |
|---|---|
| FluxVM 0.4.36 install, first VM, `doctor` | run twice on fresh Ubuntu 24.04 VMs; the second run followed this page unedited |
| k3s, Kairon 0.10.12, `doctor`, `selftest --profile quick` | run twice, with FluxVM auth off. `doctor` right after `install --wait` reported the node agent 0/1 on 0.10.12 and 0.10.13 (Helm's wait lets a one-node DaemonSet through); fixed in 0.10.14, where the same command was run and `doctor` was clean straight afterwards. On 0.10.13 or older run `kubectl -n kairon-system rollout status ds/kairon-node` first |
| Veyron 0.7.0 binary, health call | run twice |
| FluxVM with a token required, plus Kairon 0.10.13 (`fluxvm.tokenSecretName`) | run: 401 without a token, node authenticates, `selftest` passes. Studio password sign-in itself (`fluxctl user add`) was run on its own in the first clean-room run, not together with Kairon |
| Veyron console in a browser, AI assistant, multicluster, Helm install | not run |
| Upgrade, rollback, uninstall of the stack | not run |
| aarch64 hosts | binaries are cross-built and have not run on arm64 |

## Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `Unable to locate package libhivex0` during install | a fresh image has no package lists | `sudo apt-get update`, then re-run the installer |
| `/readyz` is `ok:false` (missing BPF object) | eBPF objects were not copied (older installer) | install 0.4.36 with the current installer, or see [install](install.md#if-doctor-or-readyz-complains) |
| Kairon Machines `Error`, `HTTP 401` in `kairon-node` logs | FluxVM has auth on and Kairon cannot send a token (Kairon 0.10.12 or no `fluxvm.tokenSecretName`) | use Kairon 0.10.13 with `fluxvm.tokenSecretName`, or turn FluxVM auth off (loopback only) |
| Guest cannot reach the internet | egress mode `loopback` is the default | [open egress for that VM](install.md#your-first-vm-and-the-egress-default) |
| `kubectl` says it cannot read `k3s.yaml` | the file is root-only | `sudo env KUBECONFIG=/etc/rancher/k3s/k3s.yaml kubectl ...` |
| `kaironctl selftest` fails at `boot` | FluxVM is down, wrong token, or no KVM | `kubectl -n kairon-system logs ds/kairon-node`, then step 1 |
| Veyron answers `503` | `VEYRON_API_KEY` not set | export it before `veyron api-serve` |

Related: [Install FluxVM](install.md), [Upgrade](upgrade.md), [Uninstall](uninstall.md),
[Studio access](studio-access.md), [Integrations](integrations.md).
