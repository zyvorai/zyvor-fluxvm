// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// FIXTURE DATA, DEV ONLY. A small stand-in for a FluxVM daemon so Studio can be looked at with charts that have data.
// Everything it serves is invented: 8 machines in different states and smooth synthetic load curves. It is not a model of a
// real host and must never be mistaken for one, so every page it serves carries a "FIXTURE DATA" strip.
//
//   node ui/dev/fixture/server.mjs [--port 7799] [--scenario fleet|empty|one|old]
//
//   fleet  8 machines in different states, host metrics, an hour of history (default)
//   empty  a daemon with no machines and no history yet, to see the honest empty states
//   one    a single running machine with a fresh (empty) history
//   old    like `one`, on an older daemon that has no /v1/stats or /v1/host/history
//
// It serves the built bundle (ui/node/dist) at /console/ with the same Content-Security-Policy as the daemon, answers the
// endpoints the new pages read itself, and forwards every other /v1 request to the e2e mock node (started as a child).
import http from 'node:http';
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const arg = (k, d) => { const i = process.argv.indexOf(`--${k}`); return i > 0 ? process.argv[i + 1] : d; };
const PORT = Number(arg('port', process.env.PORT || 7799));
const SCENARIO = arg('scenario', 'fleet');
const dist = fileURLToPath(new URL('../../node/dist', import.meta.url));
const mockPath = fileURLToPath(new URL('../../e2e/mock-node.mjs', import.meta.url));
const STARTED = Date.now();
const types = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.css': 'text/css; charset=utf-8', '.svg': 'image/svg+xml' };
const CSP = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data: blob:; font-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

// ---- invented machines ------------------------------------------------------------------------------------------------
const ago = (s) => new Date(Date.now() - s * 1000).toISOString();
const user = (fw) => ({ mode: 'user', forwards: fw });
const M = [
  { id: 'fx-0001', name: 'web-01', status: 'running', backend: 'qemu', ip: null, v: 2, mem: 2048, age: 3 * 86400 + 4000, labels: { 'fluxvm.stack': 'shop', team: 'web' }, net: user([{ host_port: 2222, guest_port: 22, protocol: 'tcp', host_addr: '127.0.0.1' }, { host_port: 8080, guest_port: 80, protocol: 'tcp' }]), load: [0.9, 0.5, 11000, 1.1], rss: 0.55, netB: 180e3 },
  { id: 'fx-0002', name: 'db-01', status: 'running', backend: 'qemu', ip: '10.20.0.14', v: 4, mem: 8192, age: 9 * 86400, labels: { 'fluxvm.stack': 'shop', team: 'data' }, net: { mode: 'tap', bridge: 'br0' }, load: [1.6, 0.9, 17000, 2.3], rss: 0.72, netB: 420e3 },
  { id: 'fx-0003', name: 'build-runner', status: 'running', backend: 'qemu', ip: null, v: 4, mem: 4096, age: 86400 + 700, labels: { team: 'ci' }, net: user([{ host_port: 2223, guest_port: 22, protocol: 'tcp', host_addr: '127.0.0.1' }]), load: [2.4, 1.6, 7000, 0.4], rss: 0.6, netB: 90e3 },
  { id: 'fx-0004', name: 'mac-ios-1', status: 'running', backend: 'vz', ip: '192.168.64.5', v: 4, mem: 8192, age: 5 * 86400, labels: { team: 'ios' }, net: undefined, load: [1.1, 0.7, 23000, 0.8], rss: 0.8, netB: 260e3 },
  { id: 'fx-0005', name: 'ci-cache', status: 'stopped', backend: 'qemu', ip: null, v: 2, mem: 2048, age: 20 * 86400, labels: { team: 'ci' }, net: user([]) },
  { id: 'fx-0006', name: 'edge-proxy', status: 'paused', backend: 'cloud-hypervisor', ip: '10.20.0.31', v: 1, mem: 1024, age: 2 * 86400, labels: {}, net: { mode: 'tap', bridge: 'br0' } },
  { id: 'fx-0007', name: 'nightly-test', status: 'failed', backend: 'qemu', ip: null, v: 2, mem: 4096, age: 3600 * 5, labels: { team: 'qa' }, net: user([]), error: 'qemu exited with status 1: could not open disk image nightly.qcow2: Permission denied' },
  { id: 'fx-0008', name: 'k3s-node-1', status: 'creating', backend: 'qemu', ip: null, v: 2, mem: 4096, age: 40, labels: { 'fluxvm.kube': 'dev' }, net: { mode: 'tap', bridge: 'br0' } },
];
const machines = () => (SCENARIO === 'empty' ? [] : SCENARIO === 'one' || SCENARIO === 'old' ? [{ ...M[2], name: 'demo-vm' }] : M);
const vmJson = (m) => ({ id: m.id, name: m.name, status: m.status, backend: m.backend, guest_ip: m.ip, labels: m.labels, error: m.error ?? null, created_at: ago(m.age), request: { vcpus: m.v, memory_mib: m.mem, network: m.net } });

// ---- smooth synthetic load: closed-form so the counters are cumulative and consistent between requests ----------------
const T0 = STARTED / 1000 - 7200;
const coresAt = (m, t) => { const [b, a, p, k] = m.load; return Math.max(0.02, b + a * 1.6 * Math.sin(t / (p / 9) + m.v) + 0.5 * Math.sin(t / (p / 40) + k) + 0.3 * Math.sin(t / 23 + m.mem)) * 0.16 * m.v / 2; };
// ∫ coresAt: integrated numerically in 30 s steps from T0 (cheap enough and exact enough for a fixture)
const cumCpu = (m, t) => { let s = 0; for (let x = T0; x < t; x += 30) s += coresAt(m, x) * Math.min(30, t - x); return s; };
const rssAt = (m, t) => Math.round(m.mem * 1048576 * Math.min(0.92, m.rss * (0.8 + 0.2 * Math.sin(t / 700 + m.v) + 0.04 * Math.sin(t / 53))));
const netAt = (m, t) => Math.round(m.netB * (0.6 + 0.4 * Math.sin(t / 240 + m.v) + 0.2 * Math.sin(t / 37)));
const cumNet = (m, t) => { let s = 0; for (let x = T0; x < t; x += 30) s += netAt(m, x) * Math.min(30, t - x); return s; };
const CPUS = 8, MEM_TOTAL = 32768, DISK_TOTAL = 994e9;
const running = () => machines().filter((m) => m.status === 'running');
const hostCum = (t) => ({ busy: running().reduce((a, m) => a + cumCpu(m, t), 0) * 100 + (t - T0) * 100 * 0.12, total: (t - T0) * 100 * CPUS });
const memAvail = (t) => Math.max(2048, MEM_TOTAL - 5200 - running().reduce((a, m) => a + rssAt(m, t) / 1048576, 0));

function stats() {
  const t = Date.now() / 1000;
  const h = hostCum(t);
  return {
    ts: new Date().toISOString(),
    host: { cpus: CPUS, cpu_busy_ticks: Math.round(h.busy), cpu_total_ticks: Math.round(h.total), memory_total_mib: MEM_TOTAL, memory_available_mib: Math.round(memAvail(t)), disk_total_bytes: DISK_TOTAL, disk_free_bytes: Math.round(DISK_TOTAL * 0.43 - (t - T0) * 1e3), vm_count: machines().length, vms_running: running().length },
    vms: machines().map((m) => {
      const live = m.status === 'running';
      const noCounters = m.backend === 'vz' && false;
      return { id: m.id, name: m.name, status: m.status, backend: m.backend, vcpus: m.v, memory_mib: m.mem, source: noCounters ? 'none' : m.backend === 'vz' ? 'vz-runner' : 'cgroup', cpu_seconds_total: live ? cumCpu(m, t) : null, memory_used_bytes: live ? rssAt(m, t) : null, disk_read_bytes_total: live ? Math.round((t - T0) * 40e3) : null, disk_write_bytes_total: live ? Math.round((t - T0) * 90e3) : null, net_rx_bytes_total: live ? Math.round(cumNet(m, t) * 0.7) : null, net_tx_bytes_total: live ? Math.round(cumNet(m, t) * 0.3) : null };
    }),
  };
}
function history() {
  if (SCENARIO !== 'fleet') return { interval_seconds: 5, capacity: 720, items: [] };
  const now = Date.now() / 1000;
  const items = [];
  for (let t = now - 3600; t < now - 4; t += 5) {
    items.push({ ts: new Date(t * 1000).toISOString(), memory_available_mib: Math.round(memAvail(t)), memory_total_mib: MEM_TOTAL, memory_pressure: 'normal', vms: running().map((m) => ({ vm_id: m.id, cpu_seconds_total: cumCpu(m, t), rss_bytes: rssAt(m, t) })) });
  }
  return { interval_seconds: 5, capacity: 720, items };
}

const fix = (cmd, safe = false) => ({ command: cmd, steps: null, safe, action: null, needs_sudo: false, needs_restart: false, needs_login: false, changes_security: false });
function health() {
  const n = machines().length;
  const backup = { id: 'backup.none', machine: 'fixture-host', source: 'backup', severity: 'warn', message: 'No backup of your machines yet', cause: 'Nothing has been backed up, so a failed disk would lose every machine on this host.', fix: fix('fluxctl backup create --all'), explain: 'BACKUP_NONE' };
  const failed = machines().filter((m) => m.status === 'failed').map((m) => ({ id: `vm.failed.${m.name}`, machine: 'fixture-host', source: 'vm', severity: 'fail', message: `${m.name} failed to start`, cause: m.error, fix: fix(`fluxctl logs ${m.name}`), explain: null }));
  const items = [...failed, backup];
  const light = failed.length ? 'fail' : 'warn';
  const cap = { room_for_vms: 6 - Math.min(6, running().length), macos_in_use: null, macos_limit: null, disk_free_gib: 410, summary: `Room for ${6 - Math.min(6, running().length)} more machines` };
  return { schema: 1, light, headline: `1 of 1 machine needs attention`, capacity: cap, items: [], next_action: { text: failed.length ? `Look at why ${machines().find((m) => m.status === 'failed').name} failed` : 'Back up your machines', command: failed.length ? `fluxctl logs ${machines().find((m) => m.status === 'failed').name}` : 'fluxctl backup create --all', safe: false, machine: 'fixture-host' },
    machines: [{ name: 'fixture-host', platform: 'linux', local: true, light, headline: n ? `${n} machines, ${running().length} running` : 'No machines yet', version: '0.4.35', update: null, capacity: cap, last_backup: 'never', checks_passed: 11, items: n ? items : [{ ...backup }] }] };
}
function events() {
  const ev = [];
  for (const m of machines()) {
    if (m.status === 'running') ev.push({ ts: ago(m.age > 3600 ? 1800 + (m.v * 311) : m.age), source: 'vm', event: 'vm.started', summary: `${m.name} started`, level: 'info', target: m.name, vm_id: m.id });
    if (m.status === 'failed') ev.push({ ts: ago(3600 * 4.6), source: 'vm', event: 'vm.failed', summary: `${m.name} failed to start`, level: 'error', target: m.name, vm_id: m.id });
    if (m.status === 'paused') ev.push({ ts: ago(5400), source: 'vm', event: 'vm.paused', summary: `${m.name} paused`, level: 'warn', target: m.name, vm_id: m.id });
    if (m.status === 'creating') ev.push({ ts: ago(35), source: 'vm', event: 'vm.creating', summary: `${m.name} is being created`, level: 'info', target: m.name, vm_id: m.id });
  }
  if (machines().length) ev.push({ ts: ago(86400 * 0.4), source: 'backup', event: 'backup.skipped', summary: 'Nightly backup skipped: no backup target is configured', level: 'warn' });
  return { items: ev.sort((a, b) => (a.ts < b.ts ? 1 : -1)), sources: ['vm', 'backup'], notes: [] };
}

// ---- server ------------------------------------------------------------------------------------------------------------
const MOCK_PORT = PORT + 1;
const mock = spawn(process.execPath, [mockPath], { env: { ...process.env, PORT: String(MOCK_PORT) }, stdio: 'ignore' });
const stopMock = () => mock.kill();
process.on('exit', stopMock);
for (const s of ['SIGINT', 'SIGTERM']) process.on(s, () => { stopMock(); process.exit(0); });

const banner = "(function(){var d=document.createElement('div');d.textContent='FIXTURE DATA (" + SCENARIO + "): invented, not a real daemon';d.setAttribute('role','note');d.style.cssText='position:fixed;left:8px;bottom:8px;z-index:200;padding:3px 10px;border-radius:99px;font:600 11px -apple-system,sans-serif;letter-spacing:.04em;background:#ffd60a;color:#1d1d1f;opacity:.92;pointer-events:none';document.body.appendChild(d);})();";

http.createServer((req, res) => {
  const u = new URL(req.url, 'http://x');
  const j = (o, c = 200) => { res.writeHead(c, { 'content-type': 'application/json', 'cache-control': 'no-store', 'x-fluxvm-fixture': '1' }); res.end(JSON.stringify(o)); };
  if (u.pathname.startsWith('/v1/') || u.pathname === '/healthz') {
    let m;
    if (u.pathname === '/v1/stats') return SCENARIO === 'old' ? j({ error: 'not found' }, 404) : j(stats());
    if (u.pathname === '/v1/host/history') return SCENARIO === 'old' ? j({ error: 'not found' }, 404) : j(history());
    if (u.pathname === '/v1/vms' && req.method === 'GET') return j({ items: machines().map(vmJson) });
    if ((m = u.pathname.match(/^\/v1\/vms\/([^/]+)$/)) && req.method === 'GET') { const v = machines().find((x) => x.id === m[1]); return v ? j(vmJson(v)) : j({ error: 'VM not found' }, 404); }
    if ((m = u.pathname.match(/^\/v1\/vms\/([^/]+)\/(start|stop|restart|pause|resume)$/)) && req.method === 'POST') { const v = machines().find((x) => x.id === m[1]); if (v) v.status = { start: 'running', restart: 'running', resume: 'running', stop: 'stopped', pause: 'paused' }[m[2]]; return j({ ok: true }); }
    if ((m = u.pathname.match(/^\/v1\/vms\/([^/]+)\/disks$/))) { const v = machines().find((x) => x.id === m[1]); return j({ items: v ? [{ name: 'root', path: `/var/lib/fluxvm/instances/${v.id}/root.qcow2`, bus: 'virtio', format: 'qcow2', size_bytes: 40 * 2 ** 30, allocated_bytes: 3272257536 }, ...(v.v >= 4 ? [{ name: 'data', path: `/var/lib/fluxvm/instances/${v.id}/data.qcow2`, bus: 'virtio', format: 'qcow2', size_bytes: 200 * 2 ** 30, allocated_bytes: 1073741824 }] : [])] : [] }); }
    if ((m = u.pathname.match(/^\/v1\/vms\/([^/]+)\/logs$/))) { const v = machines().find((x) => x.id === m[1]); res.writeHead(200, { 'content-type': 'text/plain' }); return res.end(v?.status === 'failed' ? `${v.error}\n` : `[    0.000000] Linux version 6.8.0 (fixture)\n[    1.204311] systemd[1]: Started Network Time Synchronization.\n[    2.911004] ${v?.name ?? 'guest'} login: (fixture log)\n`); }
    if (u.pathname === '/v1/cluster/health') return j(health());
    if (u.pathname === '/v1/events') return j(events());
    if (u.pathname === '/v1/network/egress/defaults') return j({ policy: { mode: 'allowlist', rules: [{ cidr: '10.20.0.0/16', proto: 'tcp', port: 5432, note: 'database' }, { cidr: '140.82.112.0/20', proto: 'tcp', port: 443, note: 'github' }, { cidr: '91.189.91.0/24', proto: 'tcp', port: 443, note: 'ubuntu mirror' }] }, source: 'node', running: true, enforced: { available: true, machines: {} } });
    if (u.pathname === '/v1/netobs/summary') return j(SCENARIO === 'fleet' ? { flows: 18423, dns_queries: 6120, drops: 37, bytes: 41.2e9 } : {});
    // everything else: the e2e mock node
    const p = http.request({ host: '127.0.0.1', port: MOCK_PORT, path: req.url, method: req.method, headers: req.headers }, (r) => { res.writeHead(r.statusCode || 502, r.headers); r.pipe(res); });
    p.on('error', () => j({ error: 'fixture backend is starting' }, 503));
    return req.pipe(p);
  }
  if (u.pathname === '/console') { res.writeHead(308, { location: '/console/' }); return res.end(); }
  if (u.pathname === '/console/fixture-banner.js') { res.writeHead(200, { 'content-type': types['.js'] }); return res.end(banner); }
  const rel = u.pathname.replace(/^\/console\/?/, '') || 'index.html';
  let f = path.join(dist, path.normalize(rel).replace(/^(\.\.[/\\])+/, ''));
  if (!f.startsWith(dist) || !fs.existsSync(f) || fs.statSync(f).isDirectory()) f = path.join(dist, 'index.html');
  const headers = { 'content-type': types[path.extname(f)] || 'application/octet-stream', 'content-security-policy': CSP, 'cache-control': 'no-cache' };
  res.writeHead(200, headers);
  if (f.endsWith('index.html')) return res.end(fs.readFileSync(f, 'utf8').replace('</body>', '<script src="fixture-banner.js"></script></body>'));
  fs.createReadStream(f).pipe(res);
}).listen(PORT, '127.0.0.1', () => console.log(`FIXTURE (${SCENARIO}) on http://127.0.0.1:${PORT}/console/  pid ${process.pid}`));
