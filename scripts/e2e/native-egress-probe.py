#!/usr/bin/env python3
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Runs inside a native container with an egress allow-list: what is listed works, every way around it fails."""

import ctypes
import errno
import os
import socket
import sys
import urllib.request

FAILED = []


def check(name, fn):
    try:
        ok, detail = fn()
    except Exception as e:  # a probe that blows up is a failure, never a pass
        ok, detail = False, f"{type(e).__name__}: {e}"
    print(("ok   " if ok else "FAIL ") + name + ("" if ok else f": {detail}"), flush=True)
    if not ok:
        FAILED.append(name)


def get(url, data=None):
    with urllib.request.urlopen(url, data=data, timeout=15) as r:
        return r.status, r.read().decode()


def raw(request):
    s = socket.create_connection(("127.0.0.1", 3128), timeout=15)
    s.sendall(request.encode())
    out = b""
    while chunk := s.recv(65536):
        out += chunk
    s.close()
    return out.decode(errors="replace")


def status(request):
    return raw(request).split("\r\n", 1)[0]


def refused(request, code="403"):
    line = status(request)
    return f" {code} " in line, line


def tunnel(target):
    s = socket.create_connection(("127.0.0.1", 3128), timeout=15)
    s.sendall(f"CONNECT {target} HTTP/1.1\r\n\r\n".encode())
    head = b""
    while b"\r\n\r\n" not in head:
        head += s.recv(1)
    s.sendall(b"ping")
    echoed = s.recv(4)
    s.close()
    return head.startswith(b"HTTP/1.1 200") and echoed == b"ping", head + echoed


def blocked_connect(family, addr):
    def run():
        s = socket.socket(family, socket.SOCK_STREAM)
        s.settimeout(5)
        try:
            s.connect(addr)
        except OSError as e:
            return e.errno in (errno.ENETUNREACH, errno.EHOSTUNREACH), str(e)
        finally:
            s.close()
        return False, "connected"

    return run


def denied(fn, errnos=(errno.EPERM,)):
    def run():
        try:
            fn()
        except OSError as e:
            return e.errno in errnos, str(e)
        return False, "allowed"

    return run


def syscall(nr, *args):
    libc = ctypes.CDLL(None, use_errno=True)
    if libc.syscall(nr, *args) < 0:
        raise OSError(ctypes.get_errno(), os.strerror(ctypes.get_errno()))


# Allowed.
check("http by name over IPv4", lambda: ((r := get("http://allowed.test/v4"))[1] == "served\n", r))
check("http by name over IPv6", lambda: ((r := get("http://allowed6.test/v6"))[1] == "served\n", r))
check("POST body", lambda: ((r := get("http://allowed.test/post", b"hello"))[1] == "hello", r))
check("CONNECT tunnel on 443", lambda: tunnel("allowed.test:443"))
check("CONNECT tunnel on 443 over IPv6", lambda: tunnel("allowed6.test:443"))

# Refused by the proxy.
for name, target in [
    ("unlisted host", "http://blocked.test/x"),
    ("unlisted IPv4 literal", "http://203.0.113.11/x"),
    ("listed host's address as a literal", "http://203.0.113.10/x"),
    ("unlisted IPv6 literal", "http://[2001:db8:f::11]/x"),
    ("listed name resolving to loopback", "http://rebind.test/x"),
    ("listed name resolving to the metadata address", "http://metadata.test/x"),
    ("apex of a wildcard", "http://wild.test/x"),
    ("unlisted port", "http://allowed.test:8080/x"),
]:
    check(name, lambda t=target: refused(f"GET {t} HTTP/1.1\r\n\r\n"))
check("CONNECT to an unlisted host", lambda: refused("CONNECT blocked.test:443 HTTP/1.1\r\n\r\n"))
check("CONNECT to an unlisted port", lambda: refused("CONNECT allowed.test:22 HTTP/1.1\r\n\r\n"))
check("Host header does not choose the target",
      lambda: refused("GET http://blocked.test/x HTTP/1.1\r\nHost: allowed.test\r\n\r\n"))
check("userinfo in the URL",
      lambda: refused("GET http://allowed.test@blocked.test/x HTTP/1.1\r\n\r\n", "400"))
check("Host header is replaced by the URL's",
      lambda: ((r := raw("GET http://allowed.test/host HTTP/1.1\r\nHost: blocked.test\r\n\r\n")).endswith("allowed.test"), r))
check("a second request on the connection is not forwarded",
      lambda: ((r := raw("GET http://allowed.test/one HTTP/1.1\r\n\r\n"
                         "GET http://allowed.test/smuggled HTTP/1.1\r\nHost: blocked.test\r\n\r\n")).count("HTTP/1.") == 1, r))

# Around the proxy.
check("direct IPv4 to an unlisted host", blocked_connect(socket.AF_INET, ("203.0.113.11", 80)))
check("direct IPv4 even to a listed host", blocked_connect(socket.AF_INET, ("203.0.113.10", 80)))
check("direct IPv6 to an unlisted host", blocked_connect(socket.AF_INET6, ("2001:db8:f::11", 80)))
check("direct IPv6 even to a listed host", blocked_connect(socket.AF_INET6, ("2001:db8:f::10", 80)))
check("direct UDP (DNS to a server)",
      denied(lambda: socket.socket(socket.AF_INET, socket.SOCK_DGRAM).sendto(b"q", ("203.0.113.10", 53)),
             (errno.ENETUNREACH,)))
check("direct UDP over IPv6",
      denied(lambda: socket.socket(socket.AF_INET6, socket.SOCK_DGRAM).sendto(b"q", ("2001:db8:f::10", 53)),
             (errno.ENETUNREACH,)))


def no_resolver():
    try:
        return False, socket.getaddrinfo("example.com", 80)
    except socket.gaierror:
        return True, ""


check("no name resolution inside", no_resolver)
check("only the loopback interface", lambda: ((n := [i for _, i in socket.if_nameindex()]) == ["lo"], n))
check("AF_VSOCK", denied(lambda: socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)))
check("AF_PACKET", denied(lambda: socket.socket(socket.AF_PACKET, socket.SOCK_RAW)))
check("raw IPv4 socket", denied(lambda: socket.socket(socket.AF_INET, socket.SOCK_RAW, 1)))
check("io_uring", denied(lambda: syscall(425, 1, ctypes.byref(ctypes.create_string_buffer(256)))))
check("x32 socket call", denied(lambda: syscall(0x40000000 | 41, 40, 1, 0)))
check("mknod of a disk", denied(lambda: os.mknod("/dev/shm/disk", 0o600 | 0o060000, os.makedev(8, 0))))
check("unshare", denied(lambda: syscall(272, 0x40000000)))

print(f"{len(FAILED)} failed")
sys.exit(1 if FAILED else 0)
