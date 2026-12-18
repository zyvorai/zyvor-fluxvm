# Cluster guide: FluxVM clusters on Mac minis and Linux hosts

This guide takes you from bare machines to a working cluster, with layouts for **1, 4 and 10 Mac minis** and a Linux variant.

> **Read [What has been tested](#what-has-been-tested-and-how) first.** Everything for more than one machine was exercised
> on **one** Mac that played several, or only as a printed plan. Nothing in this guide has run on two physical Macs.
> Treat your first multi-Mac setup as an acceptance test, with nothing on it you cannot lose.

## Which cluster do you mean?

FluxVM has three things that are called a cluster. Pick before you install.

| You want | Use | What you get |
|---|---|---|
| One Kubernetes cluster | `fluxctl kube cluster` | k3s, one VM per node. The main path of this guide |
| A separate Kubernetes on each Mac, set up over SSH | `fluxctl mac-fleet ... --k3s` | N independent single-node clusters. They do **not** join each other |
| One place to see and place VMs on many machines, no Kubernetes | FluxVM's fleet: `fluxvm-agent central` and node agents, `fluxctl cluster`, `fluxctl fleet` | A central, nodes, scheduling of VMs, overlay networks between Macs |

A k3s cluster **across** Macs needs the third as well: the fleet provides the private network that the Macs' VMs share.

## What you cannot do yet

Say these to yourself before buying hardware.

- **There is no published macOS engine package.** `v0.4.35` holds Linux tarballs and a Kubernetes manifest only; the
  Homebrew formula was withdrawn after 0.4.21; the *FluxVM for Mac* app bundles engine 0.4.21, which has no `fluxvm-agent`.
  Every Mac in a fleet needs a **build from source**, and `fluxctl mac-fleet --via release` has nothing to download.
- **`mac-fleet --k3s` does not build one cluster.** Each Mac gets its own.
- **Nodes joined from another Mac cannot be upgraded, drained or removed with one command.** See
  [Day two across Macs](#day-two-across-macs).
- **Nothing starts the node VMs again after a Mac reboots.** See [Power loss and reboots](#power-loss-and-reboots).
- **No load balancer** is provisioned for the API across Macs, and the kubeconfig points at a tunnel on one Mac.
- **Linux: `fluxctl kube cluster` is single-node only.** `join` and `--servers 3` are refused.
- **The fleet central cannot create VMs on a remote node** without a manual SSH forward. See
  [Linux and the FluxVM fleet](#the-fluxvm-fleet-on-linux).

## Before you start

### Hardware and sizing

Each Kubernetes node is one VM. Defaults are 2 vCPU, 4096 MiB and a 30 GiB disk (`--cpus`, `--memory-mib`, `--disk-gib`).
Disks are sparse. A server that holds embedded etcd was tested here with as little as 2048 MiB, which is a lab size, not a
recommendation.

Run **one node VM per Mac** and leave macOS room (about 4 to 6 GB):

| Mac mini RAM | Server VM | Agent VM |
|---|---|---|
| 16 GB | 4 vCPU, 8192 MiB, 60 GiB | 6 to 8 vCPU, 10240 MiB, 80 GiB |
| 24 GB | 4 vCPU, 12288 MiB, 80 GiB | 8 vCPU, 16384 MiB, 120 GiB |
| 32 GB or more | 6 vCPU, 16384 MiB, 100 GiB | 8 or more vCPU, RAM minus 8 GB, as needed |

These are planning figures, not measurements. Keep at least 40 GiB free on every Mac (`mac-fleet doctor --k3s` insists).

### Servers and agents

- A **server** runs the Kubernetes control plane and holds a copy of the datastore (embedded etcd).
- An **agent** only runs your pods.
- etcd needs a majority: **1 server tolerates no loss, 3 tolerate one, 5 tolerate two.** Use 3. Two or four servers are no
  safer than one or three.
- Three servers only protect you if they are on **three different machines**.

| Macs | Servers | Agents | Survives |
|---|---|---|---|
| 1 | 1 | 0 or more, on the same Mac | nothing. Keep backups off the Mac |
| 1, lab | 3 on the same Mac | none | a broken guest, **not** the Mac |
| 4 | mini1, mini2, mini3 | mini4 | any one Mac |
| 10 | mini1, mini2, mini3 | mini4 to mini10 | any one server Mac, and agent Macs as your pod capacity allows |

With 4 or fewer Macs you can also let the servers run pods (k3s does by default).

### Network

- All Macs on **one wired LAN**, with fixed addresses (DHCP reservations) and names that resolve (`mini1.local` or DNS).
  The overlay finds peers through each node's advertised address.
- Between the Macs allow **UDP 47100 and up** (one port per overlay network). The macOS firewall must let
  `fluxvm-vz-switch` receive.
- Every Mac must reach the **central** on **TCP 7799**. Central speaks plain HTTP unless you give it a certificate: use a
  trusted LAN, TLS in front, or an SSH forward.
- Overlay networks use `10.89.128.0/24` and upwards and an MTU of 1400. Pods use `10.42.0.0/16`.
- A `/24` is shared by all member Macs. At the default of 30 guest addresses per Mac **at most 8 Macs fit**. For 10 Macs
  create the network with `--vms-per-mac 24` or less.
- Internet access from the guests, to pull container images. For a registry mirror see
  [apple-k3s-platform.md](apple-k3s-platform.md). A fully offline install of k3s images is not automated.

### Each Mac

- Apple silicon, macOS 14 or newer.
- A user **logged in at the console**. The daemon and node agent are LaunchAgents in that session.
- For unattended minis: **FileVault off and automatic login** for a dedicated user. Otherwise nothing runs after a reboot
  until somebody types a password. See [unattended hosts](agent-density.md#unattended-hosts).
- Sleep disabled (System Settings > Energy).

### SSH

From the machine you work on:

```bash
ssh-keygen -t ed25519                       # if you have no key
ssh-add --apple-use-keychain ~/.ssh/id_ed25519
ssh-copy-id admin@mini1.local               # repeat for every Mac; Remote Login must be on
ssh admin@mini1.local true                  # accept the host key after checking its fingerprint
```

`mac-fleet` never prompts (`BatchMode=yes`) and never trusts an unknown host key unless you pass `--accept-new-hostkey`.

`kube cluster` also uses SSH, from each Mac **into its own guests**, with a key it offers to the VM at creation. If your only
key has a passphrase and is not in an agent, creation ends with the unhelpful `did not answer ssh`. Load the key, or run
from a shell that has one.

## Install FluxVM on every Mac

Build from source ([tutorial 01](tutorials/mac/01-install.md)):

```bash
xcode-select --install
brew install hivex
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit     # the directory name matters
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm
cargo build --release -p fluxctl -p fluxvm-agent -p fluxvm-vz-switch -p fluxvm-usernet
export PATH="$PWD/target/release:$PATH"
fluxctl vz doctor
```

Keep the checkout where it is: the LaunchAgents record the paths of the binaries. Copying a build to other Macs instead of
building on each has not been tested.

Start the daemon:

```bash
fluxctl service install          # LaunchAgent; or `fluxctl serve` in a terminal to try things out
curl -s http://127.0.0.1:7788/healthz
```

### Get k3s

Download the official release **yourself** and keep its checksum file. This guide was tested with `v1.36.6+k3s1`,
upgraded to `v1.37.2+k3s1`.

```bash
V=v1.36.6+k3s1
curl -fLO "https://github.com/k3s-io/k3s/releases/download/$V/k3s-arm64"
curl -fLO "https://github.com/k3s-io/k3s/releases/download/$V/sha256sum-arm64.txt"
```

Use the same version on every Mac. The guest image is `debian-13` by default (`--image` takes a local ARM64 cloud image with
systemd, cloud-init, sshd, `sha256sum` and passwordless sudo).

## Layout A: one Mac mini

```bash
fluxctl kube cluster create dev --binary ./k3s-arm64 --sha256-file ./sha256sum-arm64.txt \
    --embedded-etcd --cpus 4 --memory-mib 8192 --disk-gib 60
fluxctl kube cluster tunnel dev --install-agent       # keeps 127.0.0.1:16443 up across logins
export KUBECONFIG=~/.kube/fluxvm-apple-dev.yaml
kubectl get nodes
fluxctl kube cluster status dev
fluxctl kube cluster doctor dev
```

Add a second node on the same Mac with `fluxctl kube cluster join dev`. `--embedded-etcd` costs little and gives you
snapshots and the option to add servers later.

A three-server lab on one Mac (needs about 12 GB for the VMs at the default size):

```bash
fluxctl kube cluster create lab --servers 3 --binary ./k3s-arm64 --sha256-file ./sha256sum-arm64.txt
```

## Layout B: four Mac minis

mini1, mini2 and mini3 are servers; mini4 is an agent. mini1 also runs the fleet central and **owns** the cluster: most
cluster commands run there.

The cluster and its network share a name, here `prod`.

### 1. Central, on mini1

```bash
fluxctl cluster init                    # a LaunchAgent for the central on port 7799; prints a join command
fluxctl cluster token create --ttl 3600 --max-uses 4 --write-to ~/join.token
```

The operator token is in `~/Library/Application Support/FluxVM/central/operator-token`.

### 2. Every Mac joins the fleet, including mini1

Copy `join.token` to each Mac over SSH (mode 0600), then on each:

```bash
fluxctl cluster join http://mini1.local:7799 --token-file ~/join.token --name mini1   # mini2, mini3, mini4
```

`--advertise-url` defaults to this Mac's host name; the other Macs must be able to resolve it, because the overlay sends
to it.

On mini1:

```bash
fluxctl cluster nodes                   # four nodes, Ready
```

### 3. One network across the four Macs, on mini1

```bash
export FLUXVM_AGENT_TOKEN="$(cat "$HOME/Library/Application Support/FluxVM/central/operator-token")"
fluxctl fleet --central http://127.0.0.1:7799 networks create prod \
    --mac mini1 --mac mini2 --mac mini3 --mac mini4
unset FLUXVM_AGENT_TOKEN
```

Within one heartbeat each Mac has `~/.config/fluxvm/overlay.json`. Check on each Mac before going on.

### 4. First server, on mini1

```bash
fluxctl kube cluster create prod --embedded-etcd --binary ./k3s-arm64 --sha256-file ./sha256sum-arm64.txt \
    --cpus 4 --memory-mib 8192 --disk-gib 60
fluxctl kube cluster status prod
```

Find the server's address on the shared network, and copy the cluster token to a private file:

```bash
fluxctl exec k3s-prod -- ip -4 -o addr          # the 10.89.128.x address on the second card
```

If `fluxctl exec` cannot reach the guest (a stock cloud image has no FluxVM agent), use `fluxctl ssh k3s-prod`. In the guest:

```bash
sudo cat /var/lib/rancher/k3s/server/token      # joins servers
sudo cat /etc/rancher/k3s/agent-token           # joins agents only
```

Copy each into a file of mode 0600 on the Mac that will use it. Never paste them into a command line.

### 5. Servers on mini2 and mini3, one at a time

```bash
fluxctl kube cluster join prod --role server --node prod-mini2 --url https://10.89.128.2:6443 \
    --token-file ~/server.token --binary ./k3s-arm64 --sha256-file ./sha256sum-arm64.txt \
    --cpus 4 --memory-mib 8192 --disk-gib 60
```

Wait until `prod-mini2` is Ready, then repeat on mini3 with `--node prod-mini3`. Always give `--node`: it must be unique in
the cluster.

### 6. The agent on mini4

```bash
fluxctl kube cluster join prod --node prod-mini4 --url https://10.89.128.2:6443 \
    --token-file ~/agent.token --binary ./k3s-arm64 --sha256-file ./sha256sum-arm64.txt \
    --cpus 6 --memory-mib 10240 --disk-gib 80
```

Delete the token files when you are done.

### 7. Verify

On mini1:

```bash
fluxctl kube cluster tunnel prod --install-agent
export KUBECONFIG=~/.kube/fluxvm-apple-prod.yaml
kubectl get nodes -o wide                       # 4 Ready, INTERNAL-IP in 10.89.128.0/24
```

`kube cluster status` and `doctor` on mini1 only know about the node mini1 created. **`kubectl get nodes` is the truth for
the whole cluster.**

The tunnel goes to mini1's server. If mini1 is down, reach the API through another Mac: run
`fluxctl kube cluster tunnel prod` and `kubeconfig prod` there (a server Mac).

## Layout C: ten Mac minis

As layout B, with these differences:

- servers on mini1, mini2, mini3; agents on mini4 to mini10;
- the network needs a smaller slice per Mac:

```bash
fluxctl fleet --central http://127.0.0.1:7799 networks create prod --vms-per-mac 24 \
    --mac mini1 --mac mini2 --mac mini3 --mac mini4 --mac mini5 \
    --mac mini6 --mac mini7 --mac mini8 --mac mini9 --mac mini10
```

  With the default of 30 this fails with `network "prod" has no room for more Macs`.
- make the join token good for ten: `--max-uses 10`;
- join servers one at a time; agents may join in any order. For a loop over the agents:

```bash
for n in 4 5 6 7 8 9 10; do
  scp -p agent.token admin@mini$n.local:agent.token
  ssh admin@mini$n.local "cd zyvor-fluxvm && target/release/fluxctl kube cluster join prod --node prod-mini$n \
      --url https://10.89.128.2:6443 --token-file ~/agent.token \
      --binary ~/k3s-arm64 --sha256-file ~/sha256sum-arm64.txt && rm ~/agent.token"
done
```

  This loop is **not tested**; it needs a key in mini N's SSH agent for the guest login, see [SSH](#ssh).
- the overlay is a full mesh between all ten. Its throughput and CPU cost have not been measured.

Five servers are not needed for ten Macs unless you must survive two server Macs failing at once.

## Kubeza instead of plain k3s

k3s is the default. [#1014](https://github.com/zyvorai/zyvor-fluxvm/pull/1014) adds an opt-in,
`kube cluster create --distro kubeza --kubeza-bundle DIR`, which installs Zyvor Kubeza 1.0.0 offline from its unpacked
release bundle (the 1.0.0 bundle is in the private `zyvorai/zyvor-kubeza` repository; the public [`zyvorai/zyvor-kubeza-public`](https://github.com/zyvorai/zyvor-kubeza-public) has only pre-release `zkube` archives without the offline bundle, which this option cannot use). One Mac only: joining from another Mac,
`upgrade`, token rotation, platform changes and multi-server restore are refused, so **layouts B and C need plain k3s**.

## Deploy an application

```bash
kubectl create deployment web --image=nginx --replicas=3
kubectl expose deployment web --port=80
kubectl rollout status deployment/web
kubectl get pods -o wide
kubectl port-forward service/web 8080:80         # then open http://127.0.0.1:8080
```

To spread replicas over Macs, add a topology spread constraint on `kubernetes.io/hostname`. The node VMs sit on a private
network, so a NodePort is not reachable from your LAN by itself: use `kubectl port-forward`, or an ingress or tunnel of
your choice. Persistent volumes use k3s's local-path
provisioner: the data lives on **one** node's disk and dies with that Mac.

## Day two on the owning Mac

For nodes that this Mac created (layout A, and the owner's server in B and C):

```bash
fluxctl kube cluster status dev
fluxctl kube cluster doctor dev
fluxctl kube cluster logs dev --lines 200
fluxctl kube cluster join dev                               # add a node on this Mac
fluxctl kube cluster remove dev dev-a1 --yes                # remove it
fluxctl kube cluster remove dev dev-s2 --yes --force        # a dead node
fluxctl kube cluster upgrade dev --binary ./k3s-arm64 --sha256-file ./sha256sum-arm64.txt --drain
fluxctl kube cluster delete dev --yes
```

Upgrade one minor version at a time. A backup is taken first.

## Day two across Macs

| Task | How |
|---|---|
| Add a Mac | Install, `cluster join`, add it to the network (below), `kube cluster join ... --url` on it |
| Remove a node that lives on another Mac | On the owner: `kubectl drain NODE --ignore-daemonsets --delete-emptydir-data`. On its Mac: `fluxctl kube cluster delete prod --yes` (deletes only that Mac's VM and record). On the owner: `kubectl delete node NODE` (k3s then drops an etcd member) |
| Replace a dead Mac | `kubectl delete node NODE` on a live server, remove the Mac from the network and `fluxctl cluster remove`, then add the new one with a **new node name** |
| Replace a server | Remove it first, then join the new one. Never go below two live servers of three |
| Upgrade nodes joined from another Mac | There is no command: that Mac refuses (`upgrade the nodes of a cluster that another Mac owns from that Mac`) and the owner does not know the node. Remove the node and join it again with the new binary, **one node at a time**, servers first; or replace the binary by hand in the guest |
| Upgrade the owner's node | `fluxctl kube cluster upgrade prod ...` on the owner. It upgrades **only** the nodes the owner created |

Network membership, on the central (with `FLUXVM_AGENT_TOKEN` set as in step 3 of layout B):

```bash
fluxctl fleet --central http://127.0.0.1:7799 networks add-mac prod mini11
fluxctl fleet --central http://127.0.0.1:7799 networks remove-mac prod mini4
```

## Backup and restore

Back up on the owner, and copy the file **off the Mac**. It contains the cluster token.

```bash
fluxctl kube cluster backup prod                              # prints the file and its sha256
fluxctl kube cluster snapshot save prod before-change         # embedded etcd
fluxctl kube cluster snapshot schedule prod --cron '0 */6 * * *' --retention 20
```

Restore:

```bash
fluxctl kube cluster restore prod /path/to/backup.tar.gz --yes                    # single server
fluxctl kube cluster snapshot restore prod SNAPSHOT --yes                         # single server, etcd
fluxctl kube cluster snapshot restore prod SNAPSHOT --rejoin-servers --yes        # all servers on this Mac
```

- `--rejoin-servers` **fails** on a multi-server vz cluster without the fix in
  [#1009](https://github.com/zyvorai/zyvor-fluxvm/pull/1009) (etcd comes up on the wrong address).
- The snapshot must be on the server named by `--from-node` (default: the first); `snapshot save` writes it on the first.
- It cannot reset servers that live on **other** Macs. Delete those nodes, restore the owner's server, then join them again.
- `snapshot save` and `backup` talk to the cluster's first server. If that server is down they fail, even with the other two
  healthy.
- These back up Kubernetes objects, not the contents of persistent volumes.

## Power loss and reboots

Nothing here has been tested by cutting power to a Mac. What the code does:

1. The Mac boots. With FileVault, or without automatic login, **nothing runs** until someone logs in.
2. LaunchAgents start the daemon, the node agent, the central and any tunnel you installed.
3. **Node VMs are not started for you.** On each Mac:

```bash
fluxctl list                                     # k3s-... VMs, stopped
fluxctl start k3s-prod-mini2                     # a node joined from this Mac
fluxctl kube cluster start dev --tunnel          # a cluster this Mac owns: starts servers first
```

4. With three servers, start at least two: one alone has no quorum and the API does not answer.
5. Check `kubectl get nodes`, then `fluxctl kube cluster persist verify` on a cluster you marked with `persist mark`.

`fluxctl kube agent install` is the one path that supervises a cluster (the single-node clusters of `kube up`, which
`mac-fleet --k3s` uses).

## Many Macs, separate clusters: `mac-fleet`

If one cluster per Mac is what you want:

```yaml
# fleet.yaml
user: admin
k3s: { cpus: 4, memory_mib: 8192, disk_gib: 60 }
hosts:
  - { host: mini1.local, name: mini1, k3s: true }
  - { host: mini2.local, name: mini2, k3s: true }
```

```bash
fluxctl mac-fleet doctor -f fleet.yaml --k3s
fluxctl mac-fleet apply fleet.yaml --dry-run
```

`apply` without `--dry-run` installs a **published release**, and none exists for macOS, so today you can use `doctor`,
`status`, `exec` and the dry run, and install by hand as above. Details: [Mac fleet quickstart](mac-fleet-quickstart.md).

## Linux

### One k3s node in a VM

On an x86_64 host with KVM, with the daemon running and your user able to open `/dev/kvm`:

```bash
fluxctl kube cluster create dev --binary ./k3s --sha256-file ./sha256sum-amd64.txt
fluxctl kube cluster tunnel dev
KUBECONFIG=~/.kube/fluxvm-apple-dev.yaml kubectl get nodes
fluxctl kube cluster backup dev
fluxctl kube cluster delete dev --yes
```

`kube cluster join` and `--servers 3` are refused on Linux: they need the private VM-to-VM network, which only the macOS
backend has. For a multi-node cluster on Linux hosts, install k3s on the hosts or in VMs you network yourself, following
k3s's own documentation.

### The FluxVM fleet on Linux

On the first host (Linux with systemd or OpenRC):

```bash
curl -sfL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh -o install.sh
bash install.sh --server --version v0.4.36
```

Pass `--version`: without it the installer asks for the latest release, which is the Mac app, and gets a 404. The script on
the documentation site can be older than the one in the repository (`scripts/install.sh`).

On each other host, with the token from the server in the environment or a file:

```bash
bash install.sh --join http://SERVER:7799 --version v0.4.36 --token-file ./join.token
```

On the server:

```bash
sudo fluxctl cluster nodes                # the operator token file is readable by root only
```

**Creating VMs on a joined host.** A node's daemon listens on `127.0.0.1:7788`. The central does not send credentials when it
creates, lists or deletes VMs on a node, so exposing the daemon with API authentication does not work either. The
combination that did work in testing is an SSH forward from the central's host to each node's loopback daemon:

```bash
# on the central host, per node, kept running (for example by a systemd unit)
ssh -N -L 127.0.0.1:17791:127.0.0.1:7788 USER@node1
# on node1: set ADVERTISE_URL=http://127.0.0.1:17791 in /etc/fluxvm/agent.env, then
sudo systemctl restart fluxvm-agent
```

The installer refuses a loopback `--advertise-url`, hence the hand edit. Overlay networks are for Macs, not Linux hosts.

Removing a host: stop its agent (`bash install.sh --uninstall` there), then on the server `sudo fluxctl cluster remove NODE`.

`fluxctl cluster add USER@HOST` (join over SSH) installs packages with the host's package manager and has no option to pass a
version; it failed in testing on a host with an empty package index. Prefer running `install.sh --join` on the host.

## Troubleshooting

| You see | Cause and fix |
|---|---|
| `did not answer ssh` during create | No usable SSH identity (passphrase key not loaded), or the guest has no network. `ssh-add`, then rerun the same command |
| `create` or `join` stopped half way | Run the same command again; it resumes. `join --keep-failed` keeps a failed node for inspection |
| `no registered node named 'mini1'` | The node agent on that Mac is not running or enrolled: `~/Library/Logs/fluxvm-agent.log` |
| `network "..." has no room for more Macs` | Lower `--vms-per-mac` |
| Nodes `Ready` but pods on different Macs cannot talk | UDP 47100+ blocked, or a Mac advertises an unreachable name. Check `~/.config/fluxvm/overlay.json` on each Mac |
| `snapshot save` or `backup` fails with one server down | They use the first server. Bring it back, or run `sudo k3s etcd-snapshot save` in another server's guest |
| API gone after the first server was removed | Restart the tunnel: `fluxctl kube cluster tunnel NAME` |
| `kubectl` cannot connect after `persist cycle` or a restore | The tunnel was closed: `fluxctl kube cluster tunnel NAME` |
| `ImagePullBackOff` | The guests have no route to the registry |
| `503`, screen locked or no login session | Log in at the Mac; `fluxctl explain MAC_SESSION_LOCKED` |
| Nothing runs after a reboot | FileVault or no automatic login |
| No space left | `fluxctl mac doctor`; VM disks and images live under `~/Library/Application Support/FluxVM` |

## What has been tested, and how

Tested in December 2026 on one Apple M-series Mac with 16 GB, and one shared x86_64 Linux host.

- **Real**: the commands ran and the result was observed, on one physical machine.
- **Simulated**: real FluxVM processes and sometimes real VMs, but one machine standing in for several. It does not show
  that real NICs, firewalls, name resolution, MTU or reboots behave.
- **Plan only**: the commands were printed (`--dry-run`) or validated, not executed.
- **Not tested**.

| What | Result |
|---|---|
| One Mac, single server: create, tunnel, `kubectl`, deploy, backup and restore, upgrade 1.36.6 to 1.37.2, delete | **Real.** Works. The guests had no registry access in this test, so k3s images were loaded by hand |
| One Mac, `persist cycle` | **Real.** Data survives; the tunnel is left closed (fix in [#1011](https://github.com/zyvorai/zyvor-fluxvm/pull/1011)) |
| One Mac, three servers (2 GiB each): create (under 2 minutes), spread deployment, first server stopped, remove it, join a replacement, `upgrade --drain` | **Real, one machine.** The API kept working. `snapshot save` and `backup` failed while the first server was down. Multi-server restore failed; with [#1009](https://github.com/zyvorai/zyvor-fluxvm/pull/1009) it passed, restoring on the first and on the second server |
| Kubeza opt-in ([#1014](https://github.com/zyvorai/zyvor-fluxvm/pull/1014)): one and three servers on one Mac, backup, restore, snapshot, remove, agent join, `persist cycle` | **Real**, one Mac, guests without registry access. The Setura gateway did not run (image not pullable), Linux not tried |
| Tunnel LaunchAgent | **Real.** Works |
| k3s across two "Macs" (two private daemons, a central, node agents, a fleet overlay network, each with its own `vz` switch): one server on the first, two on the second, `join --url`, pods and service across the overlay, the first "Mac"'s server stopped and started, snapshot, upgrade refused from the non-owner | **Simulated** on one Mac, with the **real encrypted overlay between separate switches** (UDP over loopback). The API kept working with the first server stopped. Real NICs, firewalls and name resolution were not involved |
| k3s across three "Macs" on one Mac | **Not possible** in this emulation: the overlay matches a datagram's sender to a peer by IP address only, and the three emulated Macs share `127.0.0.1`, so the third could not talk to the others. Real Macs have distinct addresses |
| Earlier three-"Mac" run with all daemons sharing one switch | **Simulated**, and the overlay was not used. Pods, service, node loss and replacement worked, upgrade and remove of another Mac's node were refused |
| Fleet with 4 and 10 nodes: enrol with join tokens, list, place a VM, cordon, lose and recover a node agent, remove a node | **Simulated**: one central, three real daemons and agents on loopback, the rest `sim-node` |
| A ten-node overlay network | **Simulated** nodes, real central. Fails at the default slice, works with `--vms-per-mac 24` |
| `mac-fleet` inventories of 4 and 10 hosts | **Plan only** (`apply --dry-run`) |
| `mac-fleet doctor` over real SSH, to the test Mac itself | **Real**, read-only |
| `mac-fleet apply`, `cluster init`, `cluster join` and `cluster add` on macOS | **Not tested** |
| Linux: single-node `kube cluster` (create, tunnel, backup, restore, persist cycle, delete) | **Real**, as an unprivileged user on one x86_64 host |
| Linux: `install.sh --server` and `--join`, `cluster nodes`, `cluster remove` | **Real software in two VMs** on one host, with release `v0.4.26-rc.2`. Two installer bugs found, fixed in [#998](https://github.com/zyvorai/zyvor-fluxvm/pull/998) |
| Linux: central creating VMs on another node | **Real in VMs**: fails as shipped; works through the SSH forward described above |
| Linux: `cluster add` over SSH | **Real in VMs**: failed while installing packages |
| Two or more physical machines, real NICs and firewalls, sleep, FileVault, a reboot or power cut, ten real Macs | **Not tested** |

## More

- [k3s on a Mac](apple-k3s.md) and [platform options](apple-k3s-platform.md)
- [Private networks across Macs](cross-mac-networks.md)
- [Cluster quickstart](cluster-quickstart.md) (fleet installer), [fleet enrollment](fleet-enroll.md)
- [Mac fleet quickstart](mac-fleet-quickstart.md)
- [The fleet on one laptop with simulated Macs](fleet-quickstart.md)
