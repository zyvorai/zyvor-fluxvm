# Kubernetes on a Mac: first-time customer friction

Method: read README.md, docs/kubernetes-on-mac.md, docs/kube-connect.md and the `--help` of `fluxctl kube`, `kube up`,
`kube cluster`, `kube add`, `kube connect`, `kube reach` from `target/debug/fluxctl`. Nothing was run that creates anything.
Ranked by how likely a new customer is to hit it. Each item: where, what the customer sees, one-line fix.

## 1. No way to install on a Mac from the README quickstart

- Where: README.md:59-63 (the `curl ... install.sh | bash` block) and the "macOS." note after it.
- Sees: the first code block is the install command, but its own comment says it is Linux only; on a Mac prebuilt tarballs
  and Homebrew were withdrawn, so the customer must install Xcode tools, `brew install hivex` and run `cargo build`
  before `fluxctl kube up` exists. The Kubernetes row (README.md:83) never mentions this.
- Fix: put a Mac "Install" box above the curl line in docs/kubernetes-on-mac.md "Use it" (build command, or the app).

## 2. docs/kubernetes-on-mac.md starts `kube up` with no prerequisites

- Where: docs/kubernetes-on-mac.md:69-80 ("Use it"); `fluxctl kube up --help`.
- Sees: `fluxctl kube up` straight away. Not said up front: Apple silicon and macOS version needed, ~30 GiB disk,
  4 GiB memory taken, internet for several minutes, that the VM runner must be signed/installed, and `fluxctl vz doctor`.
  The only check is mentioned for Rosetta (line 283).
- Fix: add a 4-line "Before you start" list and run `fluxctl vz doctor` as step 0 (or have `kube up` run it and print the fix).

## 3. `kube connect` (database shell) vs `kube reach` (connectivity) vs `kube cluster`/`kube open`/`kube share`

- Where: `fluxctl kube --help`; docs/kube-connect.md:5, :47-50; README.md:78.
- Sees: "connect" reads as "connect my Mac to the cluster", but it opens psql in a pod. `reach` is the connectivity
  command, and its help apologises ("`kube connect` is the psql shell, so this is `reach`"). `kube open` (browser),
  `kube share` (Wi-Fi), `kube route` (pod IPs), `kube forward` (port), `kube host` (reverse) are five more ways to
  "get to" something with no one-line chooser.
- Fix: rename help for `connect` to "database shell (psql, redis-cli...)", add alias `kube sql`/`kube db`, and add a
  "Which command do I want?" table to `fluxctl kube --help` footer.

## 4. docs/kube-connect.md disagrees with the CLI

- Where: docs/kube-connect.md:3-5, :47-50 ("proposal, not implemented ... `kube reach`") versus `fluxctl kube reach --help`.
- Sees: a doc that says a "connect" command does not exist and might be called `reach`, while `kube reach` ships and
  README.md:78 documents it. A customer cannot tell what is real.
- Fix: update item 1 of the proposal list to "implemented as `kube reach`" and link to its section.

## 5. `kube reach` and several other commands are missing from the "Every command in one place" map

- Where: docs/kubernetes-on-mac.md:30-60 (no `kube reach`, `kube explain`; grep finds no `kube reach` in the file).
- Sees: the page that calls itself the whole map omits the two commands meant for "something is wrong".
- Fix: add a row "it does not work / I cannot reach it" -> `kube explain`, `kube reach`, `kube doctor`.

## 6. Three overlapping "what is wrong" commands

- Where: `kube explain`, `kube doctor`, `kube cluster doctor`, `kube cluster status`, `kube status` (all in `kube --help`).
- Sees: five commands that all diagnose. `kube status` prints raw JSON; `explain` exits 1 on any problem;
  `cluster doctor` is for long-lived clusters. No hint which to run first.
- Fix: make every failure message end with "Run: fluxctl kube explain", and say in `kube doctor --help` that
  `explain` is the first stop.

## 7. Sudo, password prompts and the logged-in screen are not stated up front

- Where: `kube route` help ("asks for your password"); docs/kubernetes-on-mac.md:117-127 and :559 (`kube trust`:
  "asks for your password", `sudo security remove-trusted-cert`); `kube explain` mentions "the Mac's login session";
  `kube agent install` help ("LaunchAgent of the logged-in user").
- Sees: `kube trust --install` and `kube route --install` pop a password prompt mid-script (fatal in a pipeline or over SSH);
  a LaunchAgent cluster stops being supervised when the Mac is at the login window or the screen session ends, and the
  docs only say this inside `kube explain`.
- Fix: add one "What needs your password or a logged-in desktop" table (route, trust, agent, share, rosetta install)
  near the top of the Mac doc, and print the same line in each command's help.

## 8. `kube up` help says `--cpus` and `--memory-mib` defaults but not the consequence

- Where: `fluxctl kube up --help` (`--cpus [default: 2]`, `--memory-mib [default: 4096]` have no description; `--disk-gib` is
  "only applies when created" but the sizing flags do not say they are fixed at creation, see docs:283).
- Sees: a customer runs `kube up --memory-mib 8192` on an existing cluster; nothing changes and no warning.
- Fix: print "VM already exists; --cpus/--memory-mib/--cni are fixed at creation; run `kube down --purge` to change"
  when those flags differ.

## 9. Docs say Kafka and 17 apps; the CLI lists 8

- Where: README.md:85 (`kube add postgres|redis|...|redpanda|qdrant|...|temporal`); docs/kubernetes-on-mac.md:36
  ("Postgres, Redis, Kafka and friends"); `fluxctl kube add --help` lists 8 names (help text:
  "Postgres, Redis, MySQL, MongoDB, RabbitMQ, NATS, Mailpit and Grafana").
- Sees: `kube add redpanda` (from README) may not be in the help, and "Kafka" is not an app name at all.
- Fix: generate the app list for README/docs/help from one source, and use the real name (`redpanda`) in the docs.

## 10. Help text length and jargon in `fluxctl kube --help`

- Where: `fluxctl kube --help` (about 60 commands in one flat list); words such as "Cilium", "etcd", "air-gap", "TRIM",
  "SAN", "journal", "ownership labels", "supervise", "golden", "bisect", "matrix", "chaos".
- Sees: a wall of text; `addons`, `cluster`, `kairon`, `trim`, `fetch` sit next to `up`/`down`; the five commands a new
  user needs (`up`, `status`, `env`, `run`, `down`) are not marked.
- Fix: print "Start here: up, env, run, down" first and group the rest (clap `help_heading`); say "supervise = keep it
  running in the background" once.

## 11. `kube supervise` vs `kube agent install` vs `kube up`

- Where: `kube supervise` help ("what the LaunchAgent runs"); `kube agent` help; docs/kubernetes-on-mac.md:54.
- Sees: `up` starts the cluster but `*.localhost` names, sleep and wake only work while `supervise` runs; `up` does not
  say so, and `supervise` blocks the terminal. A customer who closes the terminal loses `http://web.localhost`.
- Fix: end `kube up` output with "For http://NAME.localhost and sleep/wake keep it running: fluxctl kube agent install".

## 12. `kube cluster` versus `kube up`: two ways to make a cluster

- Where: `fluxctl kube cluster --help` (`create`, `list`, `delete`, `stop`, `start`) vs `kube up`/`down`; the help
  also says "`apple` is the old name of this group"; README.md:96 repeats "`kube apple` still works as an alias".
- Sees: `kube cluster create` and `kube up` both create a cluster, with different flags (`--embedded-etcd` only on one).
  The two likely produce clusters that the other group's checkpoints/sleep do not understand ("Single-node clusters only").
- Fix: state in `kube cluster --help` first line: "Advanced. Most people want `kube up`"; hide `apple` in help.

## 13. Cilium default is described three different ways

- Where: README.md:83 ("flannel by default on a Mac, Cilium on Linux"); `kube up --help` for `--cni`; docs/kubernetes-on-mac.md:2
  ("Cilium is opt-in"); `kube cluster` help (Cilium implied); `kube --help` top: "Cilium by default".
- Sees: the first lines of `fluxctl kube --help` say "(a server and optional workers, Cilium by default)" but on a Mac
  it is flannel; `kube up --help` then says the opposite. A customer may wait for Cilium or file a bug.
- Fix: change the top-level help to "flannel on a Mac, Cilium on Linux".

## 14. `kube route` results are reported unverified in the very doc that sells it

- Where: docs/kubernetes-on-mac.md:127 ("has not been checked yet"); `kube route` help says it works and runs
  `route` with your password.
- Sees: a command that changes the Mac's network table with sudo, with the docs admitting it was never confirmed end to end,
  lost on reboot and stale when the VM address changes.
- Fix: mark the command "experimental" in help and print `kube route --remove --install` as the undo.

## 15. Check wording of the "What 0.4.17 adds" section and release version drift

- Where: docs/kubernetes-on-mac.md:18, :28 ("0.4.17") versus README.md "current release 0.4.21".
- Sees: a Kubernetes guide whose headline version is four releases old; "built and unit-tested ... not exercised against
  a live cluster for 0.4.17" appears right under the feature list.
- Fix: rename the section "Recently added" and keep the live-tested status in a table, not a version number.

## 16. Time-travel commands only work on a single node, but `up --workers` is advertised first

- Where: `kube up --help` (`--workers`, 0 to 8); `kube checkpoint`/`sleep` help ("A single-node cluster only");
  README.md:84.
- Sees: a customer builds a 3-node cluster, then `kube checkpoint` or `kube sleep` fails or refuses.
- Fix: `kube up --workers` help: "Workers disable checkpoint, sleep and wake."

## 17. Error messages without a fix (from code scan, not run)

- Where: crates/fluxctl/src/kube_apple/ops.rs:252 (long message ending in "check `sudo cat ...` there before running this
  again"); kube_apple modules use `sudo -n` inside the guest (lifecycle.rs:1084, suc.rs:173-185, extras.rs:20), so a
  guest without passwordless sudo fails with "sudo: a password is required".
- Sees: a raw shell error from inside the VM, not "run `kube explain`".
- Fix: wrap guest command failures with "Run `fluxctl kube explain`; the VM log is `fluxctl serial NAME`".

## 18. Smaller wording clashes

- `kube down` ("Stop the forward and the VM") vs `kube cluster stop`/`delete` vs `kube rm` (deletes an app) vs `kube remove`
  (stops an `add` service): `rm` and `remove` differ and sit side by side in the help.
  Fix: rename help to "kube rm = delete an app you ran", "kube remove = stop a service you added", or merge.
- `kube restore` takes either a checkpoint or a k3s backup file and "needs --yes" only for the second: surprising.
  Fix: split into `kube restore` (checkpoint) and `kube backup restore`.
- `kube status` returns JSON; `kube checkpoints`/`kube services` return JSON; `kube apps`/`kube ps` are human text.
  Fix: default to a table on a terminal as `fleet` already does.
- `kube share` prints a QR code and opens the Mac to the Wi-Fi with no auth (kube-connect.md "Security rules" says
  no token). Fix: print the one-line warning and the expiry before it starts.
