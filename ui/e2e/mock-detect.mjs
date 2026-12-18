// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Mock of GET /v1/environment, GET /v1/host/details (and a Docker engine-less /v1/docker) for e2e/detect.cjs. It serves the REAL
// shapes: the JSON files ui/dev/fixture/*.json are written by Rust tests from the Rust structs, so this mock cannot drift from the
// daemon. The e2e switches platform and variant with POST /v1/__mock/detect {platform, variant}.
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';

const fx = (n) => JSON.parse(fs.readFileSync(fileURLToPath(new URL(`../dev/fixture/${n}`, import.meta.url)), 'utf8'));

/** The Mac mini as `GET /v1/environment` would answer it: docker CLI, QEMU and kubectl from Homebrew; no Kubernetes; no engine. */
const macEnvironment = () => {
  const base = fx('environment-linux.json');
  const finding = (id, name, kind, version) => ({ kind, id, name, version, state: 'installed', detected_by: ['binary on disk'], managed_by: 'host', studio: kind === 'tool' ? 'A client tool found on this Mac. Studio only lists it; FluxVM does not use it.' : 'Found, not managed by FluxVM, and never started or stopped by it. Studio shows it read-only.', units: [], paths: [] });
  return { ...base, platform: 'macos', kubernetes: [], runtimes: [finding('qemu', 'QEMU', 'container-runtime', null), finding('docker-cli', 'docker CLI', 'tool', '29.0.1'), finding('kubectl', 'kubectl', 'tool', null)], summary: ['QEMU found on this Mac (not managed by FluxVM). FluxVM\'s own engine does not exist yet: `fluxctl docker up` creates it, then `docker build` runs on it and builds appear in Studio.'] };
};

export const environmentFor = (platform, variant) => {
  const e = platform === 'macos' ? macEnvironment() : fx('environment-linux.json');
  if (variant === 'none') return { ...e, kubernetes: [], runtimes: [], summary: [] };
  if (variant === 'partial') return { ...e, kubernetes: e.kubernetes.map((k) => ({ ...k, version: null, api: 'needs-login', note: 'Running, version unknown: the API server asks for a login.' })), runtimes: e.runtimes.slice(0, 1) };
  if (variant === 'off') return { ...e, enabled: false, kubernetes: [], runtimes: [], summary: [] };
  return e;
};

export function detectMock(req, res, u, j, state) {
  const s = (state.detect ||= { platform: 'linux', variant: 'detected', kubeNone: false });
  if (u.pathname === '/v1/__mock/detect' && req.method === 'POST') {
    let b = '';
    req.on('data', (d) => (b += d));
    req.on('end', () => { Object.assign(s, JSON.parse(b || '{}')); j({ ok: true, ...s }); });
    return true;
  }
  // The first-run wizard: POST /v1/__mock/setup {session, status} picks what GET /v1/auth/session and GET /v1/setup/status answer.
  if (u.pathname === '/v1/__mock/setup' && req.method === 'POST') {
    let b = '';
    req.on('data', (d) => (b += d));
    req.on('end', () => { state.setup = JSON.parse(b || '{}'); j({ ok: true }); });
    return true;
  }
  if (req.headers.authorization !== 'Bearer demo') return false;
  if (u.pathname === '/v1/setup/status') {
    const st = state.setup?.status;
    if (st === 404) j({ error: 'not found' }, 404);
    else j(st ?? fx('setup-status-linux.json'));
    return true;
  }
  if (u.pathname === '/v1/environment') {
    if (s.variant === 'error') j({ error: 'scan exploded', code: 'INTERNAL' }, 500);
    else if (s.variant === 'old') j({ error: 'not found' }, 404);
    else j(environmentFor(s.platform, s.variant));
    return true;
  }
  if (u.pathname === '/v1/host/details') {
    if (s.variant === 'old') j({ error: 'not found' }, 404);
    else j(fx(s.platform === 'macos' ? 'host-details-macos.json' : 'host-details-linux.json'));
    return true;
  }
  if (u.pathname === '/v1/kube' && s.kubeNone) { j({ items: [], detected: [] }); return true; }
  if (u.pathname === '/v1/docker' && s.kubeNone) { j({ engine: { vm: null, socket: '/tmp/fluxvm-run-501/docker-engine.sock', reachable: false, reason: 'There is no Docker engine VM on this host. Make one with `fluxctl docker up`.', info: null }, containers: [], images: [], detected: [] }); return true; }
  return false;
}
