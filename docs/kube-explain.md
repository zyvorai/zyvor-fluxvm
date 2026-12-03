# fluxctl kube explain

> Status: unit-tested only. The rules are covered by tests on pure functions; the command has not yet been run against a real cluster.

One command for "why is my cluster unhealthy and what do I run?":

```
fluxctl kube explain [--name NAME] [--json]
```

It reuses the probes behind `kube status`, `kube doctor`, `kube agent status` and the Mac's login-session check, and turns them into one list, worst first, each with the exact command to run.

## What it checks

- The VM: missing or stopped, fix `fluxctl kube up --name NAME`.
- The API: VM running but `/readyz` not answering means k3s is still starting or failing, fix `fluxctl kube logs --name NAME`.
- Sleep: a cluster saved by `kube sleep` is reported as info, fix `fluxctl kube wake --name NAME`. Not a problem.
- The supervisor LaunchAgent: not installed is info only; loaded but not running after more than 3 runs is a crash loop (`fluxctl agents show kube`, `fluxctl agents logs kube`).
- The Mac's login session: locked or nobody logged in is a warning, because snapshot restore and wake fail.
- Every warning or failure from `kube doctor` (disk, VPN, DNS, clock, pods...), while the VM runs. Duplicates are removed.

## Example

```
Cluster dev is unhealthy: the Kubernetes API does not answer.

PROBLEM the Kubernetes API does not answer
        why: the VM runs, so k3s is still starting or is failing; `fluxctl kube doctor` checks DNS, disk and the clock
        run: fluxctl kube logs --name dev
INFO    the supervisor LaunchAgent is not installed
        why: nothing restarts or wakes the cluster after a reboot or crash
        run: fluxctl kube agent install
```

`--json` prints `{"verdict": "...", "findings": [{"severity": "problem|warning|info|ok", "what", "why", "fix"}]}`.

## Exit code

0 when there is no problem (warnings and info do not count), 1 when any finding is a problem.
