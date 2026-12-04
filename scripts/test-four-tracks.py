#!/usr/bin/env python3
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]


class FourTracks(unittest.TestCase):
    def test_oidc_module(self):
        text = (ROOT / "crates/fluxvm-api/src/oidc.rs").read_text()
        self.assertIn("OidcValidator", text)
        self.assertIn("JWKS", text)

    def test_mtls_headers(self):
        api = (ROOT / "crates/fluxvm-api/src/lib.rs").read_text()
        # A verified peer certificate is the identity; the headers are read only when the operator opted in.
        self.assertIn("mtls::PeerCert", api)
        self.assertIn("x-client-cert-cn", api)
        self.assertIn("tls.trust_proxy_headers", api)
        self.assertLess(api.index("get::<mtls::PeerCert>()"), api.index("tls.trust_proxy_headers"))
        config = (ROOT / "crates/fluxvm-core/src/config.rs").read_text()
        self.assertIn("pub fn mtls_enabled", config)
        serve = (ROOT / "crates/fluxctl/src/main.rs").read_text()
        self.assertIn("tls.mtls_enabled()", serve)
        self.assertIn("mtls::IdentityAcceptor", serve)

    def test_hubble_routes(self):
        api = (ROOT / "crates/fluxvm-api/src/lib.rs").read_text()
        self.assertIn("/v1/network/hubble/ui", api)
        self.assertIn("/v1/network/endpoints", api)

    def test_ch_qga_serial(self):
        ch = (ROOT / "crates/fluxvm-cloud-hypervisor/src/lib.rs").read_text()
        self.assertIn("qga.sock", ch)
        self.assertIn("socket=", ch)

    def test_kvm_lock(self):
        mem = (ROOT / "crates/fluxvm-hypervisor/src/memory.rs").read_text()
        self.assertIn("FLUXVM_KVM_LOCK_MEM", mem)
        self.assertIn("MAP_POPULATE", mem)


if __name__ == "__main__":
    unittest.main()
