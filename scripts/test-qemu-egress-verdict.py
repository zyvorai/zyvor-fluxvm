#!/usr/bin/env python3
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Allow/deny tests for bpf/fluxvm_qemu_egress.bpf.c, the cgroup_skb filter on
# the QEMU process, in every egress mode. Loads the real object, writes its
# maps and runs crafted packets through BPF_PROG_TEST_RUN. Nothing is attached
# to any cgroup. Root + Linux + bpftool.
#
#   sudo ./scripts/test-qemu-egress-verdict.py
#   FLUXVM_BPF_DIR=dist/bpf sudo ./scripts/test-qemu-egress-verdict.py
import ipaddress
import json
import os
import platform
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
from typing import NoReturn

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DENY, ALLOW = 0, 1
LOOPBACK, ALLOWLIST, AUDIT, OPEN = 0, 1, 2, 3
MODES = {LOOPBACK: "loopback", ALLOWLIST: "allowlist", AUDIT: "audit", OPEN: "open"}
TCP, UDP, ICMP = 6, 17, 1
MAX_RULE_PORTS = 4
FAILS = 0


def say(msg):
    print("test-qemu-egress-verdict: " + msg)


def skip(msg) -> NoReturn:
    say("SKIP: " + msg)
    sys.exit(0)


def check(ok, msg):
    global FAILS
    if ok:
        print("  ✅ " + msg)
    else:
        FAILS += 1
        print("  ❌ " + msg, file=sys.stderr)


def hexb(b):
    return ["%02x" % x for x in b]


def bpftool(*args, check_rc=True):
    r = subprocess.run(["bpftool", *args], capture_output=True, text=True)
    if check_rc and r.returncode != 0:
        raise RuntimeError("bpftool %s failed: %s" % (" ".join(args), r.stderr.strip()[-600:]))
    return r


class Loaded:
    def __init__(self, obj):
        self.dir = "/sys/fs/bpf/fvqemu%d" % os.getpid()
        shutil.rmtree(self.dir, ignore_errors=True)
        os.makedirs(self.dir + "/maps")
        self.prog = self.dir + "/prog"
        r = bpftool("prog", "load", obj, self.prog, "type", "cgroup_skb/egress",
                    "pinmaps", self.dir + "/maps", check_rc=False)
        self.ok = r.returncode == 0
        self.log = r.stderr

    def map(self, name):
        return "%s/maps/%s" % (self.dir, name)

    def update(self, m, key, value):
        bpftool("map", "update", "pinned", self.map(m), "key", "hex", *hexb(key),
                "value", "hex", *hexb(value))

    def delete(self, m, key):
        bpftool("map", "delete", "pinned", self.map(m), "key", "hex", *hexb(key), check_rc=False)

    def mode(self, mode):
        self.update("fluxvm_qemu_cfg", struct.pack("=I", 0), struct.pack("=II", mode, 0))

    def rule(self, cidr, ports=()):
        """ports = ((proto, port), ...); none means every port and protocol."""
        net = ipaddress.ip_network(cidr)
        value = bytearray(16)
        value[0] = len(ports)
        for i, (proto, port) in enumerate(ports):
            value[1 + i] = proto
            struct.pack_into("=H", value, 8 + 2 * i, port)
        self.update("fluxvm_qemu_allow4",
                    struct.pack("=I", net.prefixlen) + net.network_address.packed, bytes(value))

    def seen(self):
        """{(dst, port, proto, audit): packets}"""
        out = {}
        for e in json.loads(bpftool("-j", "map", "dump", "pinned", self.map("fluxvm_qemu_seen")).stdout):
            key = bytes(int(x, 16) for x in e["key"])
            value = bytes(int(x, 16) for x in e["value"])
            port, proto, audit = struct.unpack_from("=HBB", key, 4)
            out[(socket.inet_ntoa(key[:4]), port, proto, audit)] = struct.unpack_from("=Q", value)[0]
        return out

    def clear_seen(self):
        for e in json.loads(bpftool("-j", "map", "dump", "pinned", self.map("fluxvm_qemu_seen")).stdout):
            self.delete("fluxvm_qemu_seen", bytes(int(x, 16) for x in e["key"]))

    def run(self, frame):
        with tempfile.NamedTemporaryFile(delete=False) as f:
            f.write(frame)
            path = f.name
        try:
            r = bpftool("-j", "prog", "run", "pinned", self.prog, "data_in", path, "repeat", "1")
        finally:
            os.unlink(path)
        out = json.loads(r.stdout)
        out = out[0] if isinstance(out, list) else out
        return out["retval"]

    def close(self):
        shutil.rmtree(self.dir, ignore_errors=True)


# The test run takes an Ethernet frame and hands cgroup_skb the packet from L3.
def ether(proto, payload):
    return bytes.fromhex("020000000002020000000001") + struct.pack("!H", proto) + payload


def ipv4(dst, proto=TCP, port=80, frag=0, options=b""):
    l4 = struct.pack("!HH", 40000, port) + bytes(16)
    ihl = 5 + len(options) // 4
    head = struct.pack("!BBHHHBBH4s4s", 0x40 | ihl, 0, ihl * 4 + len(l4), 1, frag, 64, proto, 0,
                       socket.inet_aton("10.0.2.15"), socket.inet_aton(dst))
    return ether(0x0800, head + options + l4)


def ipv6(dst, proto=TCP, port=80):
    l4 = struct.pack("!HH", 40000, port) + bytes(16)
    src = socket.inet_pton(socket.AF_INET6, "fd00::15")
    packed = dst if isinstance(dst, bytes) else socket.inet_pton(socket.AF_INET6, dst)
    return ether(0x86DD, struct.pack("!IHBB16s16s", 0x60000000, len(l4), proto, 64, src, packed) + l4)


ONE_PORT = (("tcp/443", TCP, 443), ("udp/53", UDP, 53))
FOUR_PORTS = ((TCP, 80), (TCP, 443), (UDP, 53), (UDP, 123))

# (what, packet, allowed by the allow list, (dst, port, proto) recorded when it is not)
V4_CASES = [
    ("any-port rule, tcp", ipv4("10.1.2.3", TCP, 22), True, None),
    ("any-port rule, udp", ipv4("10.255.255.255", UDP, 9999), True, None),
    ("any-port rule, icmp", ipv4("10.1.2.3", ICMP), True, None),
    ("just outside 10/8", ipv4("11.0.0.1", TCP, 22), False, ("11.0.0.1", 22, TCP)),
    ("port rule, tcp/443", ipv4("192.0.2.10", TCP, 443), True, None),
    ("port rule, udp/53", ipv4("192.0.2.10", UDP, 53), True, None),
    ("port rule, wrong port", ipv4("192.0.2.10", TCP, 80), False, ("192.0.2.10", 80, TCP)),
    ("port rule, wrong protocol", ipv4("192.0.2.10", UDP, 443), False, ("192.0.2.10", 443, UDP)),
    ("port rule, icmp", ipv4("192.0.2.10", ICMP), False, ("192.0.2.10", 0, ICMP)),
    ("port rule, neighbouring host", ipv4("192.0.2.11", TCP, 443), False, ("192.0.2.11", 443, TCP)),
    ("port rule, later fragment", ipv4("192.0.2.10", TCP, 443, frag=0x00B9), False, ("192.0.2.10", 0, TCP)),
    ("port rule, behind IP options", ipv4("192.0.2.10", TCP, 443, options=bytes([1, 1, 1, 1])), True, None),
    ("four-port rule, last port", ipv4("203.0.113.7", UDP, 123), True, None),
    ("four-port rule, third port", ipv4("203.0.113.7", UDP, 53), True, None),
    ("four-port rule, other port", ipv4("203.0.113.7", UDP, 124), False, ("203.0.113.7", 124, UDP)),
    ("no rule", ipv4("8.8.8.8", UDP, 53), False, ("8.8.8.8", 53, UDP)),
]


def v4_loopback(prog, mode):
    for dst in ("127.0.0.1", "127.255.255.254"):
        check(prog.run(ipv4(dst)) == ALLOW, "%s: %s is allowed" % (MODES[mode], dst))


def v6_cases(prog, mode):
    name = MODES[mode]
    check(prog.run(ipv6("::1")) == ALLOW, "%s: ::1 is allowed" % name)
    want = ALLOW if mode in (AUDIT, OPEN) else DENY
    verb = "allowed" if want == ALLOW else "denied"
    # One byte away from ::1, in each of the 16 positions.
    wrong = []
    one = bytes(15) + b"\x01"
    for i in range(16):
        near = bytearray(one)
        near[i] ^= 0x80
        if prog.run(ipv6(bytes(near))) != want:
            wrong.append(i)
    check(not wrong, "%s: every address one byte away from ::1 is %s%s"
          % (name, verb, " (wrong at bytes %s)" % wrong if wrong else ""))
    for dst in ("::", "::2", "2001:db8::1", "::ffff:127.0.0.1", "fe80::1"):
        check(prog.run(ipv6(dst)) == want, "%s: %s is %s" % (name, dst, verb))


def run_mode(prog, mode):
    name = MODES[mode]
    print("== mode %s ==" % name)
    prog.mode(mode)
    prog.clear_seen()
    v4_loopback(prog, mode)
    check(prog.seen() == {}, "%s: loopback traffic is not recorded" % name)
    for what, packet, listed, flow in V4_CASES:
        prog.clear_seen()
        want = ALLOW if mode in (AUDIT, OPEN) or (mode == ALLOWLIST and listed) else DENY
        got = prog.run(packet)
        seen = prog.seen()
        if mode == OPEN or (listed and mode in (ALLOWLIST, AUDIT)):
            record = {}
        elif mode == LOOPBACK:
            # Nothing is looked up in the allow list: even listed destinations are drops.
            record = None
        else:
            record = {flow + (int(mode == AUDIT),): 1}
        ok = got == want and (len(seen) == 1 if record is None else seen == record)
        check(ok, "%s: %s: %s%s" % (name, what, "allowed" if want == ALLOW else "denied",
                                    "" if ok else " (retval %d, recorded %s)" % (got, seen)))
    v6_cases(prog, mode)


def main():
    if platform.system() != "Linux":
        skip("Linux required")
    if os.geteuid() != 0:
        skip("root required (run with sudo)")
    if not shutil.which("bpftool"):
        skip("bpftool not found")
    if subprocess.run(["findmnt", "-n", "-o", "FSTYPE", "/sys/fs/bpf"],
                      capture_output=True, text=True).stdout.strip() != "bpf":
        skip("bpffs is not mounted at /sys/fs/bpf")

    work = tempfile.mkdtemp(prefix="qemu-egress-verdict.")
    prog = None
    try:
        bpf = os.environ.get("FLUXVM_BPF_DIR")
        if not bpf:
            if not shutil.which("clang"):
                skip("clang not found (set FLUXVM_BPF_DIR to prebuilt objects)")
            bpf = os.path.join(work, "bpf")
            r = subprocess.run(["bash", os.path.join(ROOT, "scripts/build-ebpf.sh"), bpf],
                               capture_output=True, text=True)
            if r.returncode != 0:
                say("FAIL: build-ebpf.sh: " + r.stderr.strip()[-600:])
                sys.exit(1)
        prog = Loaded(os.path.join(bpf, "fluxvm_qemu_egress.bpf.o"))
        if not prog.ok:
            say("FAIL: fluxvm_qemu_egress.bpf.o does not load: " + prog.log.strip()[-600:])
            sys.exit(1)

        # Rules as qemu_egress::apply writes them.
        prog.rule("10.0.0.0/8")
        prog.rule("192.0.2.10/32", tuple((p, n) for _, p, n in ONE_PORT))
        prog.rule("203.0.113.0/24", FOUR_PORTS)

        print("== no policy written ==")
        v4_loopback(prog, LOOPBACK)
        check(prog.run(ipv4("10.1.2.3")) == DENY, "an unset mode denies even a listed destination")
        check(prog.run(ipv6("::1")) == ALLOW and prog.run(ipv6("2001:db8::1")) == DENY,
              "an unset mode allows only ::1 over IPv6")
        for mode in MODES:
            run_mode(prog, mode)
    finally:
        if prog:
            prog.close()
        shutil.rmtree(work, ignore_errors=True)

    print()
    if FAILS:
        say("%d FAILED" % FAILS)
        sys.exit(1)
    print("🎉 qemu egress verdicts PASS")


if __name__ == "__main__":
    main()
