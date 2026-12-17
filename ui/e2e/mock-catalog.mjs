// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Mock of the catalog routes (sizes, device defaults, stack templates, image build, self-test, support-bundle preview) for the UI
// e2e. Plausible shapes and the daemon's own error texts (`fluxvm_core::instancetype`); not a model of the real daemon.
// Called by mock-node.mjs before its own routes: returns true when it answered.
const NAME = /^[A-Za-z0-9._-]{1,63}$/;
const builtin = (name, vcpus, memory_mib) => ({ name, version: 1, description: `${name} size class`, builtin: true, spec: { vcpus, memory_mib } });
const T = {
  redis: { name: 'redis', kind: 'compose', title: 'Redis', summary: 'An in-memory store on port 6379.', after: 'Connect with redis-cli -p 6379.', run: 'fluxctl templates run redis', show: 'fluxctl templates show redis', file: 'services:\n  redis:\n    image: redis:7\n    ports: ["6379:6379"]\n' },
  nginx: { name: 'nginx', kind: 'k3s', title: 'nginx on k3s', summary: 'A web server on the k3s cluster.', after: 'Open the service address.', run: 'fluxctl templates run nginx', show: 'fluxctl templates show nginx', file: 'apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: nginx\n' },
};

export function catalogMock(req, res, u, send, state) {
  const p = u.pathname;
  // Every answer returns true, so the caller knows the request is handled.
  const j = (o, c) => { send(o, c); return true; };
  state.it ??= { types: [builtin('small', 1, 1024), builtin('medium', 2, 4096), builtin('large', 4, 8192)], prefs: [{ name: 'secure-windows', description: 'Windows 11 defaults', spec: { secure_boot: true, tpm: true } }], tests: null };
  const body = (cb) => { let b = ''; req.on('data', (d) => (b += d)); req.on('end', () => { let o = {}; try { o = JSON.parse(b || '{}'); } catch { return j({ error: 'invalid JSON' }, 400); } cb(o); }); return true; };
  const err = (message, code = 400) => j({ error: message }, code);
  let m;

  if (p === '/v1/instancetypes' && req.method === 'GET') return j({ items: state.it.types });
  if (p === '/v1/instancetypes' && req.method === 'POST') return body((b) => {
    if (!NAME.test(b.name || '')) return err(`invalid instancetype name ${JSON.stringify(b.name)}: use 1-63 chars of [A-Za-z0-9._-]`);
    const s = b.spec || {};
    if (!(s.vcpus >= 1)) return err('instancetype vcpus must be at least 1');
    if (!(s.memory_mib >= 128)) return err('instancetype memory_mib must be at least 128');
    if (s.max_vcpus != null && s.max_vcpus < s.vcpus) return err('instancetype max_vcpus must be >= vcpus');
    if (s.max_memory_mib != null && s.max_memory_mib < s.memory_mib) return err('instancetype max_memory_mib must be >= memory_mib');
    const same = state.it.types.filter((t) => t.name === b.name);
    const version = b.version ?? (same.reduce((a, t) => Math.max(a, t.version), 0) + 1);
    const at = same.find((t) => t.version === version);
    if (at && !b.replace) return err(`instancetype ${b.name}:${version} already exists (use replace to overwrite it)`);
    if (at && at.builtin) return err(`instancetype ${b.name}:${version} is built in and cannot be replaced`);
    const t = { name: b.name, version, ...(b.description ? { description: b.description } : {}), created_at: new Date().toISOString(), spec: s };
    state.it.types = [...state.it.types.filter((x) => !(x.name === b.name && x.version === version)), t];
    j(t, 201);
  });
  if ((m = p.match(/^\/v1\/instancetypes\/([^/]+)$/))) {
    const [name, ver] = decodeURIComponent(m[1]).split(':');
    const found = state.it.types.filter((t) => t.name === name && (!ver || t.version === Number(ver))).sort((a, b) => b.version - a.version);
    if (req.method === 'GET') return found.length ? j(found[0]) : err(`instancetype ${JSON.stringify(decodeURIComponent(m[1]))} not found`, 404);
    if (req.method === 'DELETE') {
      if (!found.length) return err(`instancetype ${JSON.stringify(name)} not found`, 404);
      if (found.every((t) => t.builtin)) return err(`instancetype ${name} is built in and cannot be deleted`);
      state.it.types = state.it.types.filter((t) => !found.includes(t) || t.builtin);
      res.writeHead(204); res.end(); return true;
    }
  }
  if (p === '/v1/preferences' && req.method === 'GET') return j({ items: state.it.prefs });
  if (p === '/v1/preferences' && req.method === 'POST') return body((b) => {
    if (!NAME.test(b.name || '')) return err(`invalid preference name ${JSON.stringify(b.name)}: use 1-63 chars of [A-Za-z0-9._-]`);
    if (state.it.prefs.some((x) => x.name === b.name) && !b.replace) return err(`preference ${JSON.stringify(b.name)} already exists (use replace to overwrite it)`);
    const t = { name: b.name, ...(b.description ? { description: b.description } : {}), created_at: new Date().toISOString(), spec: b.spec || {} };
    state.it.prefs = [...state.it.prefs.filter((x) => x.name !== b.name), t];
    j(t, 201);
  });
  if ((m = p.match(/^\/v1\/preferences\/([^/]+)$/))) {
    const name = decodeURIComponent(m[1]);
    const f = state.it.prefs.find((x) => x.name === name);
    if (req.method === 'GET') return f ? j(f) : err(`preference ${JSON.stringify(name)} not found`, 404);
    if (req.method === 'DELETE') { if (!f) return err(`preference ${JSON.stringify(name)} not found`, 404); state.it.prefs = state.it.prefs.filter((x) => x !== f); res.writeHead(204); res.end(); return true; }
  }

  if (p === '/v1/stack-templates' && req.method === 'GET') return j({ schema: 1, templates: Object.values(T).map(({ file, ...t }) => t) });
  if ((m = p.match(/^\/v1\/stack-templates\/([^/]+)$/)) && req.method === 'GET') { const t = T[decodeURIComponent(m[1])]; if (!t) return err(`there is no template called ${m[1]}; the gallery lists them`, 404); const { show, ...d } = t; return j(d); }
  if ((m = p.match(/^\/v1\/stack-templates\/([^/]+)\/run$/)) && req.method === 'POST') {
    const t = T[decodeURIComponent(m[1])];
    if (!t) return err(`there is no template called ${m[1]}; the gallery lists them`, 404);
    if (t.kind === 'k3s') return err('this template needs a FluxVM k3s cluster and none is running; start one with `fluxctl kube up`, then run it again', 422);
    return j({ template: t.name, started: true, services: ['redis'], ports: ['6379'] });
  }

  if (p === '/v1/images/build' && req.method === 'POST') return body((b) => {
    if (!b.source || !b.output) return err('source and output are required');
    if (String(b.source).includes('missing')) return err(`could not read ${b.source}: No such file or directory (os error 2)`, 500);
    j({ output: b.output, format: b.format || 'qcow2' });
  });
  if (p === '/v1/images/catalog' && req.method === 'POST') return body((b) => j({ name: b.name, source: b.source, format: b.format || 'qcow2', sha256: 'c0ffee'.repeat(10) + 'abcd' }, 201));
  if ((m = p.match(/^\/v1\/images\/catalog\/([^/]+)\/rename$/)) && req.method === 'POST') return body((b) => j({ name: b.new_name, format: 'qcow2' }));
  if ((m = p.match(/^\/v1\/images\/catalog\/([^/]+)\/export$/)) && req.method === 'POST') return body((b) => { if (!String(b.path || '').startsWith('/')) return err('the destination must be an absolute path'); res.writeHead(204); res.end(); });

  if (p === '/v1/self-test' && req.method === 'GET') return j(state.it.tests);
  if (p === '/v1/support-bundle/preview' && req.method === 'GET') return j({ files: [{ name: 'MANIFEST.txt', bytes: 1200 }, { name: 'health.json', bytes: 5300 }, { name: 'logs/fluxvm.log', bytes: 98000 }], skipped: [{ what: 'journal', why: 'journalctl is not installed' }], bytes: 104500, note: 'Review before sharing; secrets are removed but check for anything private.', sent_anywhere: false });
  if (p === '/v1/support-bundle' && req.method === 'POST') { res.writeHead(200, { 'content-type': 'application/gzip', 'content-disposition': 'attachment; filename="fluxvm-support-20261217-101500.tar.gz"', 'x-fluxvm-support-skipped': '1' }); res.end(Buffer.from([0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3])); return true; }
  if (p === '/v1/egress/check' && req.method === 'POST') return body(() => j({ allowed: false, reason: 'not on the allow list' }));
  return false;
}
