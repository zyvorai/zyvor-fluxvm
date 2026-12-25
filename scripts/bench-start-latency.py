#!/usr/bin/env python3
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Request-to-first-command-output latency, per runtime and per way of starting.

Starts its own throwaway `fluxctl serve` daemons (one per engine setting), drives the REST API and times every sample
on the client: the clock starts when the start request is sent and stops when a command run in that guest has printed
a fresh nonce. Needs root, /dev/kvm and a flat-ext4 guest image with the guest agent
(scripts/build-native-guest-image.sh). Only VMs and pools this script created are touched.

    sudo scripts/bench-start-latency.py --fluxctl target/release/fluxctl \\
        --hypervisor target/release/fluxvm-hypervisor --image guest.raw --kernel vmlinux --out results

Scenarios: cold (create), restore (start a stopped VM from a memory snapshot), pool (claim a paused warm member),
fork (in-tree KVM engine only). A scenario a runtime cannot do on this host is reported with its error, never dropped.
"""

import argparse
import json
import math
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid

RUNTIMES = {
    # name: (fluxvm_engine, backend)
    "kvm": ("kvm", "flux-vm"),
    "firecracker": ("firecracker", "firecracker"),
    "qemu": ("kvm", "qemu"),
    "cloud-hypervisor": ("kvm", "cloud-hypervisor"),
}
SCENARIOS = ["cold", "restore", "pool", "fork"]
READY_DEADLINE = 180


class ApiError(RuntimeError):
    pass


class Daemon:
    def __init__(self, args, engine, port):
        self.url = f"http://127.0.0.1:{port}"
        # Short path: unix socket names are limited to about 100 bytes.
        self.dir = tempfile.mkdtemp(prefix="fvb.", dir=args.work_dir)
        cfg = os.path.join(self.dir, "config.toml")
        with open(cfg, "w", encoding="utf-8") as f:
            f.write(
                f'listen = "127.0.0.1:{port}"\n'
                f'state_dir = "{self.dir}/state"\n'
                f'run_dir = "{self.dir}/run"\n'
                f'fluxvm_engine = "{engine}"\n'
                f'fluxvm_hypervisor_binary = "{os.path.abspath(args.hypervisor)}"\n'
            )
        self.log_path = os.path.join(self.dir, "serve.log")
        self.log = open(self.log_path, "w", encoding="utf-8")
        self.proc = subprocess.Popen([args.fluxctl, "--config", cfg, "serve"], stdout=self.log, stderr=subprocess.STDOUT)
        deadline = time.monotonic() + 60
        while True:
            try:
                self.call("GET", "/healthz")
                return
            except (ApiError, OSError):
                if self.proc.poll() is not None or time.monotonic() > deadline:
                    raise ApiError("daemon did not start: " + self.tail()) from None
                time.sleep(0.2)

    def call(self, method, path, body=None, timeout=300):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.url + path, data=data, method=method)
        req.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                raw = resp.read()
        except urllib.error.HTTPError as e:
            raise ApiError(f"{method} {path}: {e.code} {e.read().decode(errors='replace')[:600]}") from None
        return json.loads(raw) if raw else {}

    def tail(self, lines=40):
        with open(self.log_path, encoding="utf-8", errors="replace") as f:
            return "".join(f.readlines()[-lines:])

    def start_phases(self):
        """Where the last start from a snapshot spent its time, from the daemon's log. A build that does not log it
        gives nothing."""
        with open(self.log_path, encoding="utf-8", errors="replace") as f:
            lines = [line for line in f if "snapshot start timing" in line]
        if not lines:
            return {}
        line = re.sub(r"\x1b\[[0-9;]*m", "", lines[-1])
        return {k: int(v) for k, v in re.findall(r"\b(disk_ms|vmm_ms)=(\d+)", line)}

    def exec(self, vm, command, timeout=15):
        r = self.call("POST", f"/v1/vms/{vm}/agent", {"command": command, "timeout_seconds": timeout})
        if "exit_code" not in r:
            raise ApiError(f"exec: {json.dumps(r)[:300]}")
        return r

    def first_output(self, vm, deadline=READY_DEADLINE):
        """Retries until a command in the guest prints a nonce made for this call."""
        nonce = uuid.uuid4().hex
        end = time.monotonic() + deadline
        while True:
            try:
                if self.exec(vm, f"echo {nonce}", 5).get("stdout", "").strip() == nonce:
                    return
                last = "wrong output"
            except (ApiError, OSError) as e:
                last = str(e)
            if time.monotonic() > end:
                raise ApiError(f"no command output within {deadline}s: {last}")
            time.sleep(0.005)

    def delete(self, vm):
        for path, method in ((f"/v1/vms/{vm}/kill", "POST"), (f"/v1/vms/{vm}", "DELETE")):
            try:
                self.call(method, path)
            except (ApiError, OSError):
                pass

    def close(self):
        try:
            for vm in self.call("GET", "/v1/vms").get("items", []):
                self.delete(vm["id"])
        except (ApiError, OSError, AttributeError):
            pass
        self.proc.terminate()
        try:
            self.proc.wait(20)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        self.log.close()
        shutil.rmtree(self.dir, ignore_errors=True)


def spec(args, backend, name):
    s = {
        "name": name,
        "backend": backend,
        "image": os.path.abspath(args.image),
        "kernel": os.path.abspath(args.kernel),
        "vcpus": args.vcpus,
        "memory_mib": args.memory_mib,
        "network": {"mode": "none"},
        "agent": {"enabled": True},
    }
    if backend in ("qemu", "cloud-hypervisor"):
        s["kernel_args"] = "console=ttyS0 reboot=k panic=1 root=/dev/vda rw"
    return s


def ms(since):
    return round((time.monotonic() - since) * 1000, 1)


def ready_vm(d, args, backend, name):
    vm = d.call("POST", "/v1/vms", spec(args, backend, name))["id"]
    d.first_output(vm)
    return vm


def cold(d, args, backend, n, sample):
    for i in range(n):
        t0 = time.monotonic()
        vm = d.call("POST", "/v1/vms", spec(args, backend, f"cold-{i}"))["id"]
        try:
            api = ms(t0)
            d.first_output(vm)
            sample(ms(t0), {"api_ms": api})
        finally:
            d.delete(vm)


def restore(d, args, backend, n, sample):
    vm = ready_vm(d, args, backend, "snap-src")
    try:
        # Let first-boot units finish so every restore resumes a settled guest.
        time.sleep(args.settle)
        t0 = time.monotonic()
        d.call("POST", f"/v1/vms/{vm}/snapshot", {"tag": "warm", "memory": True})
        save = ms(t0)
        for _ in range(n):
            d.call("POST", f"/v1/vms/{vm}/kill")
            t0 = time.monotonic()
            d.call("POST", f"/v1/vms/{vm}/start-from-snapshot", {"tag": "warm"})
            api = ms(t0)
            d.first_output(vm)
            total = ms(t0)
            sample(total, {"api_ms": api, "snapshot_save_ms": save, **d.start_phases()})
    finally:
        d.delete(vm)


def pool(d, args, backend, n, sample):
    name = f"bench-{backend}"
    d.call("POST", "/v1/pools", {"name": name, "size": 1, "template": spec(args, backend, "tmpl")})
    try:
        for i in range(n):
            end = time.monotonic() + READY_DEADLINE + 60
            while not d.call("GET", f"/v1/pools/{name}").get("members"):
                if time.monotonic() > end:
                    raise ApiError("the pool did not refill: " + d.tail(15))
                time.sleep(0.5)
            # The claim starts a refill, which boots a VM. Let the sample finish on its own where it can.
            t0 = time.monotonic()
            vm = d.call("POST", f"/v1/pools/{name}/claim", {"name": f"claim-{i}"})["id"]
            try:
                api = ms(t0)
                d.first_output(vm)
                sample(ms(t0), {"api_ms": api})
            finally:
                d.delete(vm)
    finally:
        try:
            d.call("DELETE", f"/v1/pools/{name}")
        except ApiError:
            pass


def fork(d, args, backend, n, sample):
    parent = ready_vm(d, args, backend, "fork-parent")
    try:
        time.sleep(args.settle)
        for i in range(n):
            t0 = time.monotonic()
            r = d.call("POST", f"/v1/vms/{parent}/fork", {"count": 1, "namePrefix": f"child-{i}"})
            child = r["items"][0]["id"]
            try:
                api = ms(t0)
                d.first_output(child)
                total = ms(t0)
                c = r["fork"]["children"][0]
                sample(total, {
                    "api_ms": api,
                    "parent_snapshot_ms": r["fork"]["parent_snapshot_ms"],
                    "prepare_ms": c["prepare_ms"],
                    "restore_ms": c["restore_ms"],
                    "identity_ms": c["identity"]["ms"],
                })
            finally:
                d.delete(child)
    finally:
        d.delete(parent)


IDENTITY_PROBE = (
    "echo machine_id=$(cat /etc/machine-id); echo hostname=$(hostname); "
    "echo boot_id=$(cat /proc/sys/kernel/random/boot_id); "
    "echo urandom=$(head -c16 /dev/urandom | od -An -tx1 | tr -d ' \\n'); "
    "echo ssh=$(cat /etc/ssh/ssh_host_ed25519_key.pub 2>/dev/null | cut -d' ' -f2); "
    "echo token=$(sha256sum /etc/fluxvm-guest-agent.token | cut -c1-64)"
)


def probe(d, vm):
    out = d.exec(vm, IDENTITY_PROBE)["stdout"]
    return dict(line.split("=", 1) for line in out.splitlines() if "=" in line)


def same_fields(a, b):
    """Which identity values two guests share. Only the yes/no is reported, never the values."""
    return {k: bool(a[k]) and a[k] == b.get(k) for k in a}


def security(d, args, backend):
    out = {}
    vm = ready_vm(d, args, backend, "sec")
    try:
        time.sleep(args.settle)
        d.call("POST", f"/v1/vms/{vm}/snapshot", {"tag": "sec", "memory": True})
        seen = []
        for _ in range(2):
            d.call("POST", f"/v1/vms/{vm}/kill")
            d.call("POST", f"/v1/vms/{vm}/start-from-snapshot", {"tag": "sec"})
            d.first_output(vm)
            seen.append(probe(d, vm))
        out["two_restores_of_one_snapshot_share"] = same_fields(*seen)
        if RUNTIMES_BY_NAME_HAS_FORK.get(backend):
            children = d.call("POST", f"/v1/vms/{vm}/fork", {"count": 2, "namePrefix": "sec-child"})["items"]
            try:
                out["two_fork_children_share"] = same_fields(*(probe(d, c["id"]) for c in children))
            finally:
                for c in children:
                    d.delete(c["id"])
    finally:
        d.delete(vm)
    return out


RUNTIMES_BY_NAME_HAS_FORK = {"flux-vm": True}

# Where a guest spends time on the commands an identity reset runs. Timed inside the guest, on a fork child's twin.
GUEST_COSTS = {
    "ssh_keygen_all": "rm -f /tmp/k/etc/ssh/*; mkdir -p /tmp/k/etc/ssh; ssh-keygen -A -f /tmp/k",
    "cloud_init_clean": "cloud-init clean --logs",
    "networkctl_reload": "networkctl reload",
}


def guest_costs(d, args, backend):
    vm = ready_vm(d, args, backend, "costs")
    try:
        time.sleep(args.settle)
        out = {}
        for name, command in GUEST_COSTS.items():
            took = []
            for _ in range(5):
                r = d.exec(
                    vm,
                    "a=$(cut -d' ' -f1 /proc/uptime); (" + command + ") >/dev/null 2>&1; rc=$?; "
                    "b=$(cut -d' ' -f1 /proc/uptime); echo $rc $a $b",
                    60,
                )["stdout"].split()
                took.append({"rc": int(r[0]), "ms": round((float(r[2]) - float(r[1])) * 1000)})
            out[name] = took
        return out
    finally:
        d.delete(vm)


def percentile(values, p):
    """Nearest rank."""
    v = sorted(values)
    return v[max(0, math.ceil(p / 100 * len(v)) - 1)]


def summarize(samples):
    out = {"ok": len(samples)}
    if samples:
        totals = [s["total_ms"] for s in samples]
        out.update(p50_ms=percentile(totals, 50), p95_ms=percentile(totals, 95), min_ms=min(totals), max_ms=max(totals))
        for k in samples[0]:
            if k != "total_ms":
                out[f"{k[:-3]}_p50_ms"] = percentile([s[k] for s in samples], 50)
    return out


def sh(*cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=20).stdout.strip().split("\n")[0]
    except (OSError, subprocess.SubprocessError):
        return "unavailable"


def host_info(args):
    cpu = "unknown"
    mem = 0
    try:
        with open("/proc/cpuinfo", encoding="utf-8") as f:
            cpu = next(line.split(":", 1)[1].strip() for line in f if line.startswith("model name"))
        with open("/proc/meminfo", encoding="utf-8") as f:
            mem = round(int(f.readline().split()[1]) / 1048576, 1)
    except (OSError, StopIteration):
        pass
    with tempfile.TemporaryDirectory(dir=args.work_dir) as t:
        open(f"{t}/a", "wb").write(b"x" * 4096)
        reflink = subprocess.run(["cp", "--reflink=always", f"{t}/a", f"{t}/b"], capture_output=True).returncode == 0
    return {
        "cpu": cpu,
        "cpus": os.cpu_count(),
        "memory_gib": mem,
        "kernel": platform.release(),
        "filesystem": sh("findmnt", "-no", "FSTYPE", "-T", args.work_dir),
        "reflink": reflink,
        "virtualization": sh("systemd-detect-virt"),
        "image": os.path.basename(args.image),
        "image_apparent_mib": os.stat(args.image).st_size >> 20,
        "image_allocated_mib": os.stat(args.image).st_blocks >> 11,
        "guest_kernel": os.path.basename(args.kernel),
        "guest_vcpus": args.vcpus,
        "guest_memory_mib": args.memory_mib,
        "firecracker": sh("firecracker", "--version"),
        "cloud_hypervisor": sh("cloud-hypervisor", "--version"),
        "qemu": sh("qemu-system-x86_64", "--version"),
        "commit": args.commit,
        "label": args.label,
        "shared_ci_runner": bool(os.environ.get("GITHUB_ACTIONS")),
    }


def markdown(report):
    h = report["host"]
    lines = [
        f"## Start latency: {h['label']} (`{h['commit']}`)",
        "",
        "Request sent to first command output, client-side. p50/p95 are nearest-rank over the listed samples.",
        "",
        f"Host: {h['cpu']}, {h['cpus']} CPUs, {h['memory_gib']} GiB, Linux {h['kernel']}, {h['filesystem']} "
        f"(reflink: {'yes' if h['reflink'] else 'no'}), virtualization: {h['virtualization']}. "
        f"Guest: {h['guest_vcpus']} vCPU, {h['guest_memory_mib']} MiB, {h['image']} "
        f"({h['image_allocated_mib']} MiB allocated), network none.",
    ]
    if h["shared_ci_runner"]:
        lines += ["", "Shared CI runner, nested virtualization: noisy. Compare runs from one job only, not across hosts."]
    lines += ["", "| runtime | start | samples | p50 ms | p95 ms | min ms | max ms | API returned p50 ms |",
              "|---|---|---|---|---|---|---|---|"]
    notes = []
    for r in report["results"]:
        if r.get("p50_ms") is not None:
            lines.append(
                f"| {r['runtime']} | {r['scenario']} | {r['ok']} | {r['p50_ms']:.0f} | {r['p95_ms']:.0f} | "
                f"{r['min_ms']:.0f} | {r['max_ms']:.0f} | {r.get('api_p50_ms', 0):.0f} |"
            )
        if r.get("error"):
            notes.append(f"- {r['runtime']} {r['scenario']}: {r['error'][:300]}")
    for r in report["results"]:
        if r.get("disk_p50_ms") is not None:
            lines += ["", f"{r['runtime']} restore phases (p50 ms): disk copy {r['disk_p50_ms']:.0f}, "
                      f"VMM start and memory load {r['vmm_p50_ms']:.0f}."]
    forks = [r for r in report["results"] if r["scenario"] == "fork" and r.get("p50_ms") is not None]
    for r in forks:
        lines += ["", f"Fork phases (p50 ms): parent snapshot {r['parent_snapshot_p50_ms']:.0f}, prepare "
                  f"{r['prepare_p50_ms']:.0f}, restore {r['restore_p50_ms']:.0f}, identity reset "
                  f"{r['identity_p50_ms']:.0f}."]
    if notes:
        lines += ["", "Not measured:", *notes]
    for key in ("security", "guest_costs"):
        if report.get(key):
            lines += ["", f"{key}: `{json.dumps(report[key])}`"]
    return "\n".join(lines) + "\n"


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--fluxctl", required=True)
    p.add_argument("--hypervisor", required=True)
    p.add_argument("--image", required=True)
    p.add_argument("--kernel", required=True)
    p.add_argument("--out", required=True, help="directory for results.json and results.md")
    p.add_argument("--work-dir", default="/var/tmp")
    p.add_argument("--runtimes", default=",".join(RUNTIMES))
    p.add_argument("--scenarios", default=",".join(SCENARIOS))
    p.add_argument("--runs", type=int, default=20, help="samples for restore, pool and fork")
    p.add_argument("--cold-runs", type=int, default=10)
    p.add_argument("--vcpus", type=int, default=1)
    p.add_argument("--memory-mib", type=int, default=512)
    p.add_argument("--settle", type=float, default=15, help="seconds a source guest runs before it is snapshotted")
    p.add_argument("--commit", default="unknown")
    p.add_argument("--label", default="run")
    p.add_argument("--extras", action="store_true", help="also run the identity probe and guest command timings")
    args = p.parse_args()
    os.makedirs(args.out, exist_ok=True)
    report = {"host": host_info(args), "results": []}
    functions = {"cold": cold, "restore": restore, "pool": pool, "fork": fork}

    def save():
        with open(os.path.join(args.out, "results.json"), "w", encoding="utf-8") as f:
            json.dump(report, f, indent=2)
        with open(os.path.join(args.out, "results.md"), "w", encoding="utf-8") as f:
            f.write(markdown(report))

    for i, name in enumerate(args.runtimes.split(",")):
        engine, backend = RUNTIMES[name]
        daemon = Daemon(args, engine, 17820 + i)
        try:
            for scenario in args.scenarios.split(","):
                if scenario == "fork" and name != "kvm":
                    continue
                samples = []

                def sample(total, extra):
                    samples.append({"total_ms": total, **extra})
                    print(f"{name} {scenario} #{len(samples)}: {total:.0f} ms {extra}", flush=True)

                n = args.cold_runs if scenario == "cold" else args.runs
                error = None
                try:
                    functions[scenario](daemon, args, backend, n, sample)
                except (ApiError, OSError, KeyError, ValueError) as e:
                    error = f"{type(e).__name__}: {e}".replace("\n", " ")
                    print(f"{name} {scenario} failed: {error}\n{daemon.tail()}", file=sys.stderr, flush=True)
                row = {"runtime": name, "scenario": scenario, "requested": n, **summarize(samples), "samples": samples}
                if error:
                    row["error"] = error
                report["results"].append(row)
                save()
            if args.extras and name == "kvm":
                for key, fn in (("security", security), ("guest_costs", guest_costs)):
                    try:
                        report[key] = fn(daemon, args, backend)
                    except (ApiError, OSError, KeyError, ValueError, IndexError) as e:
                        report[key] = {"error": str(e)[:600]}
                    save()
        finally:
            daemon.close()
    save()
    print(markdown(report))
    # The in-tree engine is the one this repository owns: a run that could not measure it is a failure.
    broken = [r for r in report["results"] if r["runtime"] == "kvm" and r.get("error")]
    return 1 if broken else 0


if __name__ == "__main__":
    sys.exit(main())
