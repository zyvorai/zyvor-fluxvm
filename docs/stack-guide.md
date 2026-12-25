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
| Veyron | **0.7.1** | Public container image `ghcr.io/zyvorai/veyron:0.7.1` (no pull Secret) with the Helm chart `charts/veyron` at tag `v0.7.1` of `zyvorai/veyron`; the release binary `veyron-linux-amd64` is the alternative | The image is **public**. Signing in with Haven needs 0.7.1 or newer: 0.7.0 has no ES256 support. The end-to-end run of this guide used the 0.7.0 **binary**, see [what is proven](#what-is-proven-and-what-is-not) |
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
- Ports used on the host: 7788 (FluxVM, loopback), 6443 (k3s API), 8090 (kairon-node), 30151 (Veyron in the cluster, the chart's
  NodePort) or 5151 (Veyron binary), 31653 (Kairon UI, if enabled).
- For the image path in step 4: `git`, `helm` 3 and `openssl` on the host. The chart is in the Veyron repository and is not published as a package.

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE).
> Under the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md), you
> may evaluate for 60 days on any number of nodes (no production use) and use up to 3 nodes, production
> included, without an Order; beyond that, subject to its terms (section 2), a paid Order is required. Kairon and Veyron carry their own licence files. See [NOTICE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/NOTICE).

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

`/readyz` must say `"ok":true`. If it does not, read `doctor`: each failure prints its fix. The installer (run as root with
`--service --yes`) has already fetched and checksum-verified the Debian 13 guest image, so there is nothing to download.
Check that it is there and start one VM to prove KVM works:

```bash
ls -l /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2
sudo env HOME=$HOME fluxctl --config /etc/fluxvm.toml run \
  /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 --name first -l guide -- uname -a
```

Only if that file is missing (the installer ran without root, or an installer older than 0.4.36), fetch it yourself:
`sudo mkdir -p /var/lib/fluxvm/images && sudo curl -fL -o /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2`.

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

### Turn on the node relay (needed for Veyron's logs, snapshots and console): **verified**

Veyron reaches the VMs' logs, snapshots, guest commands and the browser console through a relay that `kairon-node` runs on
port 8090. **Kairon runs the relay only if it was installed with `console.enabled=true`** (off by default: `kairon-node` then logs
"VNC console relay disabled", nothing listens on 8090 and the Secret `kairon-console-token` does not exist). Add the settings to
the install, or upgrade an existing one:

```bash
$K kaironctl upgrade --reuse-values --set console.enabled=true \
  --set console.vmSocketDir=/var/lib/fluxvm/instances --wait --timeout 8m
```

The browser VNC console also needs node setup on every Kairon node: give the relay user (UID 65532) access to the VM sockets and
make FluxVM create group-writable files. Without it the console dialog stays black.

```bash
sudo apt-get install -y acl
sudo setfacl -R -m u:65532:rwX,d:u:65532:rwX /var/lib/fluxvm/instances
sudo mkdir -p /etc/systemd/system/fluxvm.service.d
printf '[Service]\nUMask=0002\n' | sudo tee /etc/systemd/system/fluxvm.service.d/console-acl.conf > /dev/null
sudo systemctl daemon-reload && sudo systemctl restart fluxvm
```

(The same steps are in [Kairon's getting started](https://github.com/zyvorai/zyvor-kairon/blob/main/docs/getting-started.md) and
[Veyron's install page](https://github.com/zyvorai/veyron/blob/main/docs/install.md#how-veyron-connects-to-kairon).) If you only
want the Machines in Veyron's list, you can skip this section; logs, snapshots and the console then answer an error.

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

Veyron runs in the k3s cluster from the public image **`ghcr.io/zyvorai/veyron:0.7.1`**, installed with the Helm chart from the
Veyron repository (tag `v0.7.1`; its `Chart.yaml` has `version` and `appVersion` 0.7.1). No pull Secret is needed. The chart's
default `image.tag` is `latest`, which moves, so always pin the tag. The alternative, a release binary on the host, is
[step 4b](#4b-alternative-the-release-binary).

**Proof level of this path: not run word for word.** Checked on 2026-12-20: the image `ghcr.io/zyvorai/veyron:0.7.1` can be
resolved anonymously (a `linux/amd64` image, digest of the index `sha256:b15e2941065c0fa7a27e848a445d68b85f8a4d3fc438354c35cd4ae1f822e796`;
there is no arm64 image) and the values below were read from the chart at `v0.7.1`. The values file below was rendered with `helm template` (image `ghcr.io/zyvorai/veyron:0.7.1`, the `veyron-kairon` Secret loaded, the 8090 egress rule, NodePort 30151). The container was not started for this
page. An earlier run on 2026-12-19 (Veyron 0.7.0 image, chart `v0.7.0`, Kairon 0.10.14, k3s) pulled the image, ran the pod and, with
`integrations.existingSecret`, served logs, snapshots and the browser console through the relay; see
[Veyron's install page](https://github.com/zyvorai/veyron/blob/main/docs/install.md#path-2-in-the-cluster-helm-or-manifests).

Install the chart. The credentials go into a `0600` values file, not onto the command line. The relay Secret (Kairon's relay
token, see [the node relay](#turn-on-the-node-relay-needed-for-veyrons-logs-snapshots-and-console-verified)) is created first, in the
namespace the chart will use:

```bash
K="sudo env KUBECONFIG=/etc/rancher/k3s/k3s.yaml"
git clone --depth 1 --branch v0.7.1 https://github.com/zyvorai/veyron.git && cd veyron
$K kubectl create namespace veyron-system

# the relay Secret: three settings, loaded into the Veyron pod by integrations.existingSecret
umask 077
$K kubectl -n kairon-system get secret kairon-console-token -o jsonpath='{.data.token}' | base64 -d > relay-token
$K kubectl -n veyron-system create secret generic veyron-kairon \
  --from-file=KAIRON_NODE_CONSOLE_TOKEN=relay-token \
  --from-literal=VEYRON_KAIRON_NODE_URL='https://{node_ip}:8090' \
  --from-literal=VEYRON_KAIRON_NODE_TLS_INSECURE=1
rm relay-token

# the console login: user admin, a password and an API key of your own
NODE_IP=$(hostname -I | awk '{print $1}')      # an IPv4 address of this node
{
  printf 'auth:\n  apiKey: "%s"\n  adminPassword: "%s"\n' "$(openssl rand -hex 24)" "$(openssl rand -hex 16)"
  printf 'integrations:\n  existingSecret: veyron-kairon\n'
  printf 'tls:\n  extraSANs: ["%s"]\n' "$NODE_IP"
  printf 'networkPolicy:\n  extraEgress:\n    - to:\n        - ipBlock:\n            cidr: %s/32\n      ports:\n        - {port: 8090, protocol: TCP}\n' "$NODE_IP"
} > veyron-values.yaml

$K helm upgrade --install veyron ./charts/veyron -n veyron-system \
  --set image.repository=ghcr.io/zyvorai/veyron --set image.tag=0.7.1 -f veyron-values.yaml --wait --timeout 5m
```

Notes on each value (all from `charts/veyron/values.yaml` at `v0.7.1`):

| Value | Why |
|---|---|
| `image.tag=0.7.1` | pins the image; the chart default is `latest` |
| `auth.apiKey`, `auth.adminPassword` | the API key and the password of the console user `admin`. Left empty, the chart makes random ones on the first install and keeps them. Helm stores the values you pass in its release record, so treat `veyron-values.yaml` and that record as secret |
| `integrations.existingSecret` | **the chart does not load a relay Secret by itself**; this names the Secret `veyron-kairon` above, which holds `VEYRON_KAIRON_NODE_URL`, `KAIRON_NODE_CONSOLE_TOKEN` and `VEYRON_KAIRON_NODE_TLS_INSECURE`. Keep `{node_ip}` **literal**: Veyron replaces it per VM with that VM's node address |
| `networkPolicy.extraEgress` | the chart's default NetworkPolicy allows only DNS and the Kubernetes API, so the relay on port 8090 is blocked (logs, snapshots and the console then answer HTTP 502). Use the node's **IPv4** address as a `/32` |
| `tls.extraSANs` | adds the node IP to the chart's self-signed certificate (the browser still warns). Use `tls.existingSecret` for a real certificate |

Without the relay Secret and the egress rule, Veyron lists Machines but `veyron logs`, snapshots, guest commands and the browser
console fail. The browser VNC console also needs the node setup (ACL and `UMask`) from step 3.

Read the credentials back and check it. The service is a NodePort on **30151**:

```bash
$K kubectl -n veyron-system rollout status deploy/veyron-api
KEY=$($K kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.api-key}' | base64 -d)
curl -sk -H "Authorization: Bearer $KEY" https://127.0.0.1:30151/api/v1/health
$K kubectl -n veyron-system get secret veyron-api-key -o jsonpath='{.data.admin-password}' | base64 -d; echo   # console password
```

You should see `"status":"healthy"`. The console is `https://<node-ip>:30151/console` (user `admin`; the certificate is self-signed).
`/healthz` answers `401` without a key. Do not paste the key or password into shell history on a shared host.
`helm`, the NodePort on 30151 and the image-store PVC (50Gi by default, `imageStore.persistence=false` for a lab) are as in the
chart; see [Veyron's deploy page](https://github.com/zyvorai/veyron/blob/main/docs/deploy.md#2-helm). Systemd and the AI
assistant are **not verified** here.

### 4b. Alternative: the release binary

**Verified** with the release binary (Veyron 0.7.0), including the relay to Kairon (logs, snapshots, snapshot restore) and the
browser console. This is the path the 2026-12-19 end-to-end run used. The binary listens on port 5151 on the host and does not
run in the cluster. For the Haven sign-in below use a **0.7.1 or newer** binary (change `v0.7.0` to `v0.7.1` in the URLs): 0.7.0 cannot verify Haven's ES256 tokens.

```bash
curl -fsSL -o veyron https://github.com/zyvorai/veyron/releases/download/v0.7.0/veyron-linux-amd64
curl -fsSL -o SHA256SUMS https://github.com/zyvorai/veyron/releases/download/v0.7.0/SHA256SUMS
grep veyron-linux-amd64 SHA256SUMS | sed 's/veyron-linux-amd64/veyron/' | sha256sum -c -
sudo install -m 755 veyron /usr/local/bin/veyron

sudo sh -c 'umask 077; mkdir -p /root/veyron; cd /root/veyron
  openssl rand -hex 24 > api-key; openssl rand -hex 32 > jwt
  openssl req -x509 -newkey rsa:2048 -nodes -days 30 -subj /CN=localhost -keyout tls.key -out tls.crt 2>/dev/null'
# the relay settings (needs the node relay from step 3)
sudo sh -c 'umask 077; cd /root/veyron; export KUBECONFIG=/etc/rancher/k3s/k3s.yaml
  kubectl -n kairon-system get secret kairon-console-token -o jsonpath="{.data.token}" | base64 -d > relay-token
  { printf "VEYRON_KAIRON_NODE_URL=https://{node_ip}:8090\nVEYRON_KAIRON_NODE_TLS_INSECURE=1\n"
    printf "KAIRON_NODE_CONSOLE_TOKEN=%s\n" "$(cat relay-token)"; } > relay.env; rm relay-token'
sudo sh -c 'cd /root/veyron; export KUBECONFIG=/etc/rancher/k3s/k3s.yaml \
  VEYRON_API_KEY=$(cat api-key) VEYRON_JWT_SECRET=$(cat jwt) VEYRON_JWT_ISSUER=veyron
  set -a; . ./relay.env; set +a
  nohup veyron api-serve --host 127.0.0.1 --port 5151 --tls --tls-cert tls.crt --tls-key tls.key \
    > serve.log 2>&1 < /dev/null &'
```

The API key is the console password for the `admin` user and stays in `/root/veyron/api-key`; read it from there and do
not paste it into a shell history. The certificate is self-signed, so a browser shows a warning.

What the three relay settings are (the exact table is in [Veyron's install page](https://github.com/zyvorai/veyron/blob/main/docs/install.md#how-veyron-connects-to-kairon)):

| Variable | Value |
|---|---|
| `VEYRON_KAIRON_NODE_URL` | `https://{node_ip}:8090`, with `{node_ip}` written **literally**: Veyron replaces it per VM with that VM's node address. A fixed address makes VMs on other nodes answer "VM not found" |
| `VEYRON_KAIRON_NODE_TLS_INSECURE` | `1` while the relay uses its own self-signed certificate |
| `KAIRON_NODE_CONSOLE_TOKEN` | the relay token, kept by Kairon in the Secret `kairon-console-token` (key `token`) in `kairon-system` |

The token is read into a file and the settings are loaded from a `0600` file, never typed on a command line.
Without them, `veyron logs`, snapshots, guest commands and the browser console fail with HTTP 502.

Check it (binary, port 5151):

```bash
sudo sh -c 'K=$(cat /root/veyron/api-key); curl -sk -H "Authorization: Bearer $K" https://127.0.0.1:5151/api/v1/health'
```

You should see `"status":"healthy"`. Note that `/healthz` answers `401` without a key. The log line
`VM backend: kairon` shows Veyron found Kairon. Run under systemd, in a cluster, or with the AI assistant: see
[Veyron's install page](https://github.com/zyvorai/veyron/blob/main/docs/install.md) (systemd and the AI assistant were **not
verified** here).

## Sign in through Haven (optional)

[Haven](https://github.com/zyvorai/zyvor-haven) is the identity provider for the stack. Its integration docs are
at <https://zyvorai.github.io/zyvor-haven/integrations/>. Short version, from the 2026-12-19 end-to-end run (done with a Veyron build from
`main` before 0.7.1 existed; 0.7.1 itself was not used for that run):

- **Veyron's console** has a "Sign in with SSO" button. Register a Haven client with `haven-idp client create --product veyron` and follow
  what it prints. **ES256 is supported since Veyron 0.7.1**, so the public image `ghcr.io/zyvorai/veyron:0.7.1` can verify Haven's ID tokens;
  0.7.0 and older refuse them ([Veyron identity docs](https://github.com/zyvorai/veyron/blob/main/docs/identity.md#signing-in-with-haven)).
  Veyron's redirect URI is its callback `<base>/api/v1/auth/sso/callback`.
- **Veyron needs two things for roles, or everyone is read-only.** Haven has no `groups` claim in the ID token by default. Give the Veyron
  client a **claim-mapping rule** that emits a claim `veyron_group` from the user's Haven groups, and set
  **`VEYRON_OIDC_ROLE_CLAIM=veyron_group`** on Veyron (the chart value is `oidc.roleClaim`). With Veyron's default group names
  (`veyron-admins` is admin, `veyron-editors` is write) emit those values or set `VEYRON_OIDC_GROUP_ADMIN` / `_WRITE` to match. The rule
  is in [Veyron's identity docs](https://github.com/zyvorai/veyron/blob/main/docs/identity.md#signing-in-with-haven) and Haven's
  [claim-mapping.md](https://github.com/zyvorai/zyvor-haven/blob/main/docs/claim-mapping.md).
- **With the Helm install**, put the settings in a Secret and name it in `oidc.existingSecret`. Setting that makes the chart ignore its
  other `oidc.*` values, so the Secret must hold every key: `VEYRON_OIDC_ISSUER`, `VEYRON_OIDC_CLIENT_ID`, `VEYRON_OIDC_CLIENT_SECRET`,
  `VEYRON_OIDC_REDIRECT_URIS` (plural: the sign-in button reads this one), `VEYRON_OIDC_PROVIDER_NAME=Haven` and
  `VEYRON_OIDC_ROLE_CLAIM=veyron_group`. The chart's own `oidc.redirectUri` sets `VEYRON_OIDC_REDIRECT_URI` (singular), which the
  SSO sign-in button does not read, so do not rely on it for this. Not run with the chart: the 2026-12-19 run set these as environment variables.
- **Kairon's dashboard** has a "Sign in with SSO" button too (register `haven-idp client create --product kairon`). Sign-out there is local
  only: the Haven session stays, so clicking SSO again signs you straight back in. **A fix is in progress** (Kairon sign-out that also ends the
  Haven session); it is not released, so do not rely on it yet.
- **FluxVM Studio has no OIDC login.** Its token page (`/console/#/token`) forwards whatever token you paste as
  `Authorization: Bearer`. FluxVM reads the role claim (`fluxvm_role`, then `role`) from the **ID token**: paste the ID token of a user whose Haven
  client maps `fluxvm_role`, and an admin user is admin. A Haven **access token** is accepted but always read-only.

Verified once in a browser and with API calls on 2026-12-19; a production Haven was not tried.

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
| Veyron 0.7.1 public image with the chart `v0.7.1` (step 4) | **not run.** Checked 2026-12-20: the image resolves anonymously (amd64 only) and the values come from the chart at `v0.7.1`. The 0.7.0 image with chart `v0.7.0` ran on 2026-12-19: pod 1/1, console answered, relay with `integrations.existingSecret` and `extraEgress` served logs, snapshots and the console |
| FluxVM with a token required, plus Kairon 0.10.13 (`fluxvm.tokenSecretName`) | run: 401 without a token, node authenticates, `selftest` passes. Studio password sign-in itself (`fluxctl user add`) was run on its own in the first clean-room run, not together with Kairon |
| Veyron relay to Kairon (logs, snapshots, snapshot restore) and the browser VNC console | run 2026-12-19 (Veyron 0.7.0 binary, Kairon 0.10.14): logs and snapshots worked, a restore worked on the second try (the first hit a host I/O stall), and Chrome showed the guest's login prompt in the console |
| Veyron sign-in with Haven (`veyron_group` claim mapping plus `VEYRON_OIDC_ROLE_CLAIM`), FluxVM roles from a Haven ID token | run 2026-12-19 with a Veyron build from `main`, not with the 0.7.1 release and not through the chart; see [Sign in through Haven](#sign-in-through-haven-optional) |
| AI assistant, multicluster, Helm install of the whole stack | not run |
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
| Logs, snapshots or the console answer 502; or the console dialog stays black | the relay is off or not set up: Kairon without `console.enabled=true`, no `VEYRON_KAIRON_NODE_URL` / `KAIRON_NODE_CONSOLE_TOKEN`, or no ACL on the VM sockets | [turn on the node relay](#turn-on-the-node-relay-needed-for-veyrons-logs-snapshots-and-console-verified) and load `relay.env` |

Related: [Install FluxVM](install.md), [Upgrade](upgrade.md), [Uninstall](uninstall.md),
[Studio access](studio-access.md), [Integrations](integrations.md).
