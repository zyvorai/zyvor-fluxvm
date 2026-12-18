# 10 Stacks and containers

**Goal:** bring up several VMs from one file, and know your container options.

## A two-service stack

Needs the daemon (`fluxctl serve`). Make a folder with a `fluxvm.toml`:

```bash
mkdir -p ~/fluxvm-demo/proj && cd ~/fluxvm-demo/proj
echo hello > marker.txt
cat > fluxvm.toml <<'EOF'
name = "demo"

[defaults]
image = "debian-13"
cpus = 1
memory_mib = 1024

[service.db]
run = [
  "mkdir -p /srv/db && echo db-ok > /srv/db/index.html",
  "nohup python3 -m http.server 5500 --directory /srv/db >/dev/null 2>&1 &",
]
expose = [5500]          # other services reach this as db:5500
ports = ["18500:5500"]   # and you reach it at 127.0.0.1:18500
ready = "python3 -c \"import urllib.request;urllib.request.urlopen('http://127.0.0.1:5500')\""

[service.app]
depends_on = ["db"]
volumes = ["./:/srv/app"]
after_up = ["python3 -c \"import urllib.request;print(urllib.request.urlopen('http://db:5500/').read().decode().strip())\" > /tmp/db-reply"]
EOF
fluxctl up
```

```console
creating demo-db…
waiting for ssh on 192.168.64.4…
demo-db is up at 192.168.64.4
creating demo-app…
waiting for ssh on 192.168.64.2…
demo-app is up at 192.168.64.2
running after_up for demo-app…
stack demo is up
```

```bash
fluxctl ps
fluxctl ssh demo-app -- 'cat /tmp/db-reply; getent hosts db; cat /srv/app/marker.txt'
curl http://127.0.0.1:18500/
```

```console
app              demo-app                     running    192.168.64.2
db               demo-db                      running    192.168.64.4

db-ok
192.168.64.1    demo-db db
hello
db-ok
```

Guests on Apple's NAT cannot talk to each other, so `expose`d ports are relayed through the Mac: `db` resolves to the
gateway address.

Running `fluxctl up` again creates nothing. Take it down:

```bash
fluxctl down            # --keep only stops the VMs
```

```console
deleting demo-app…
deleting demo-db…
```

`fluxctl up --dry-run` is only for the first-run setup ([12](12-kubernetes.md)); in a folder with a `fluxvm.toml` it is
refused, as `fluxctl up --help` says. All stack keys: [stacks](../../macos-stacks.md). A bigger example: [`examples/fluxvm.toml`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/fluxvm.toml)
(it publishes port 5000, which macOS's AirPlay Receiver often holds).

## Import a Compose file

```bash
fluxctl import-compose docker-compose.yml          # --out fluxvm.toml to write it
```

For a file with a `postgres` service (one named volume and one bind mount) and an `nginx` service:

```console
warning: service db: volume skipped: ./init:/docker-entrypoint-initdb.d: bind mounts are not supported for container services; use a named volume
name = "shop"

[service.db]
container = "postgres:17"
env = ["POSTGRES_PASSWORD=dev"]
expose = [5432]
volumes = ["pgdata:/var/lib/postgresql/data"]

[service.web]
container = "nginx:alpine"
depends_on = ["db"]
ports = ["8000:80"]
```

Read the warnings. Bringing up container services was **not run while writing this**.

## Which container option?

| Option | What it is | Good for |
|---|---|---|
| `fluxctl sandbox run IMAGE` | one lightweight VM per container | isolation, quick one-offs |
| the daemon's built-in `docker.sock` | a Docker API subset, VM per container | simple `docker run`; no Compose, bind mounts or user networks |
| `fluxctl docker up` | a real `dockerd` in one VM | `docker build`, Compose, bind mounts, networks |

> **None of these three was run while writing this.** Container sandboxes need boot artifacts built on Linux arm64 and
> pull images from a registry; the Docker engine installs Docker from the internet on first boot.

```bash
fluxctl sandbox run alpine:3.22 --rm -- echo hi          # see container sandboxes
fluxctl docker up --share ~/work                          # first time takes a few minutes
eval "$(fluxctl docker env)"                              # point this shell's docker CLI at it
docker compose up -d
fluxctl docker down                                       # --purge also deletes the VM and its data
```

`--share` is fixed when the engine VM is created. Note that `fluxctl docker up` also creates a `fluxvm` docker CLI
context. Read [Docker engine](../../docker-engine.md), [container sandboxes](../../oci-sandboxes.md),
[replacing Docker](../../REPLACE-DOCKER.md) and [migrating](../../MIGRATE-OFF-DOCKER.md).

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| `up` fails on a port | Change `ports` |
| A dependent service never starts | Its dependency's `ready` command keeps failing; SSH in and run it |
| Cloud-init changes ignored | `packages` and `run` apply on first boot; `up` recreates a service whose definition changed |
| A bind mount in Docker is empty | That folder was not in `--share` when the engine was created |

Next: [11 `fluxctl mac` features](11-fluxctl-mac.md)
