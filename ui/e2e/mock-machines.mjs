// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The per-machine tool routes of the mock node API (power, resources, guest, snapshots and backups, CBT, security, diagnostics) and the
// catalog detail routes (branch, volume, pool, templates). Not a model of the daemon: it answers with the shapes the daemon uses, keeps a
// little state so a change is visible on the next read, and refuses changes for the read-only token `viewer` with the daemon's 403.
// mock-node.mjs calls `handle()` first; it returns true when it answered.

const uuid = (n) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const now = () => Date.now();
const iso = (ms) => new Date(ms).toISOString();

export function decorate(vms) {
  const web = vms.find((v) => v.name === 'web-01');
  if (web) {
    web.request = { ...web.request, qga: { enabled: true }, network: { mode: 'user', forwards: [{ host_port: 8080, guest_port: 80, protocol: 'tcp' }, { host_port: 2222, guest_port: 22, protocol: 'tcp', host_addr: '127.0.0.1' }] }, cdroms: [{ name: 'install', path: '/var/lib/fluxvm/iso/ubuntu-24.04.iso' }, { name: 'tools', path: '' }] };
  }
  const edge = vms.find((v) => v.name === 'edge-demo');
  if (edge) edge.hibernation = { dir: '/var/lib/fluxvm/hibernation/vm-2', saved_at: iso(now() - 7.2e6) };
  const mac = vms.find((v) => v.name === 'build-mac');
  if (mac) mac.request = { ...mac.request, apple: { usernet: true } };
}

export function createMachinesMock(vms) {
  decorate(vms);
  const st = { frozen: new Set(), fs: new Set(), ops: [], jobs: new Map(), diag: [], balloon: new Map(), templates: [{ name: 'debian-13' }, { name: 'ubuntu-24.04' }], vmTemplates: [{ name: 'web-small', description: '2 vCPU, 2 GiB, ubuntu', created_at: iso(now() - 8.6e7), spec: {} }, { name: 'ci-runner', description: null, created_at: iso(now() - 2e8), spec: {} }], signin: new Map(), usernet: { allow_cidrs: ['10.0.0.0/8'], deny_cidrs: [], allow_ports: [], deny_ports: [25], dns_allow: [], dns_deny: ['*.ads.example'], allow_private: false, allow_cidrs6: [], deny_cidrs6: [] }, branches: new Map(), sets: 0 };
  const byId = (id) => vms.find((v) => v.id === id);

  return function handle(req, res, u, j) {
    const p = u.pathname;
    const method = req.method;
    const viewer = req.headers.authorization === 'Bearer viewer';
    const readBody = (cb) => { let b = ''; req.on('data', (d) => (b += d)); req.on('end', () => { let o = {}; try { o = b ? JSON.parse(b) : {}; } catch { return j({ error: 'invalid JSON body' }, 400); } cb(o); }); };
    const mine = /^\/v1\/(vms\/|snapshots|branches|volumes\/|pools\/|templates|vm-templates|cbt|cbt-jobs|backups\/|egress\/check)/.test(p);
    if (!mine) return false;
    if (viewer && method !== 'GET') { j({ error: 'this token has the read-only role; changing things needs admin', code: 'FORBIDDEN' }, 403); return true; }
    const admin = !viewer;
    let m;

    // ---- the admin probe the forms use to know the role ------------------------------------------------------------------
    if (p === '/v1/egress/check' && method === 'POST') { j({ allowed: false, host: 'selftest.invalid', reason: 'no rule' }); return true; }

    // ---- machine-wide ------------------------------------------------------------------------------------------------------
    if (p === '/v1/vms/import-hibernated' && method === 'POST') { readBody((b) => { if (b.id === uuid(2)) return j({ error: `VM ${b.id} already exists on this host` }, 400); if (!/^[0-9a-f-]{36}$/.test(String(b.id))) return j({ error: 'invalid id' }, 400); const v = { id: b.id, name: 'imported-' + b.id.slice(0, 4), status: 'stopped', backend: 'qemu', guest_ip: null, labels: {}, request: { vcpus: 2, memory_mib: 2048 }, hibernation: { dir: '/x' } }; vms.push(v); j(v); }); return true; }
    if (p === '/v1/templates') { if (method === 'GET') { j({ items: st.templates }); return true; } if (method === 'POST') { readBody((b) => { if (!b.name || !b.image_ref) return j({ error: 'name and image_ref are required' }, 400); if (b.image_ref === 'nope:0') return j({ error: 'skopeo: manifest unknown: nope:0' }, 500); st.templates.push({ name: b.name }); j({ name: b.name }, 201); }); return true; } }
    if (p === '/v1/vm-templates') { if (method === 'GET') { j({ items: st.vmTemplates }); return true; } if (method === 'POST') { readBody((b) => { if (st.vmTemplates.some((t) => t.name === b.name) && !b.replace) return j({ error: `template ${b.name} already exists (use replace)` }, 409); st.vmTemplates = st.vmTemplates.filter((t) => t.name !== b.name); st.vmTemplates.push({ name: b.name, description: b.description ?? null, created_at: iso(now()), spec: b.spec }); j({ name: b.name }, 201); }); return true; } }
    if (p === '/v1/snapshots/delete') { j({ error: 'snapshot not found' }, 404); return true; }
    if ((m = p.match(/^\/v1\/volumes\/([^/]+)$/)) && method === 'GET') { const all = { 'build-cache': { name: 'build-cache', path: '/var/lib/fluxvm/volumes/build-cache.raw', format: 'raw', size_gib: 100, size_bytes: 107374182400, allocated_bytes: 4.2e9, attached_to: ['web-01'] }, scratch: { name: 'scratch', path: '/var/lib/fluxvm/volumes/scratch.raw', format: 'raw', size_gib: 20, size_bytes: 21474836480, allocated_bytes: 0, attached_to: [] } }; const v = all[decodeURIComponent(m[1])]; v ? j(v) : j({ error: 'volume not found' }, 404); return true; }
        if ((m = p.match(/^\/v1\/pools\/([^/]+)$/)) && method === 'GET') { const n = decodeURIComponent(m[1]); if (!['warm-web', 'ci'].includes(n)) { j({ error: 'pool not found' }, 404); return true; } j({ name: n, size: n === 'ci' ? 2 : 4, template: { name: 'warm', image: '/var/lib/fluxvm/images/ubuntu-24.04.qcow2', vcpus: 2, memory_mib: 2048, backend: 'qemu' }, members: n === 'ci' ? [] : [uuid(21), uuid(22), uuid(23)], claimed_total: n === 'ci' ? 0 : 17, ready: n === 'ci' ? 0 : 3, pending: n === 'ci' ? 2 : 1 }); return true; }
    if ((m = p.match(/^\/v1\/branches\/([^/]+)$/)) && method === 'GET') { const id = m[1]; if (!/^[12]{8}-/.test(id)) { j({ error: `branch ${id} not found` }, 404); return true; } j({ id, name: id.startsWith('1') ? 'golden' : 'after-deploy', source_vm: 'vm-0', source_name: 'web-01', parent_branch: id.startsWith('1') ? null : '11111111-1111-1111-1111-111111111111', created_at: iso(now() - 3.6e6), vcpus: 2, memory_mib: 2048, state_bytes: 2.1e9, labels: id.startsWith('1') ? { 'fluxvm.dev/keep': 'true' } : {} }); return true; }
    if ((m = p.match(/^\/v1\/branches\/([^/]+)\/export$/)) && method === 'POST') { readBody((b) => (String(b.path).startsWith('/') ? j({ branch: m[1], path: b.path }) : j({ error: 'export path must be absolute' }, 400))); return true; }
    if (p === '/v1/branches/import' && method === 'POST') { readBody((b) => (b.path === '/srv/missing' ? j({ error: '/srv/missing is not a branch bundle (no manifest.json)' }, 400) : j({ id: uuid(77), name: b.name || 'imported', source_vm: 'vm-0', source_name: 'web-01', created_at: iso(now()), vcpus: 2, memory_mib: 2048, state_bytes: 1e9, labels: {} }, 201))); return true; }
    if ((m = p.match(/^\/v1\/cbt-jobs\/([^/]+)$/)) && method === 'GET') { const job = st.jobs.get(m[1]); if (!job) { j({ error: `CBT job ${m[1]} not found` }, 404); return true; } const t = (now() - job.t0) / 3000; const done = t >= 1; j({ id: job.id, kind: job.kind, vmId: job.vm, state: done ? (job.fail ? 'failed' : 'succeeded') : 'running', phase: done ? 'done' : t < 0.5 ? 'copying' : 'uploading', bytesDone: Math.round(Math.min(1, t) * 4.2e9), bytesTotal: 4.2e9, createdAt: iso(job.t0), finishedAt: done ? iso(job.t0 + 3000) : undefined, error: done && job.fail ? 'access denied: the bucket refused the key' : undefined, fullRequired: false, manifestKey: done && !job.fail && job.kind === 'backup' ? `${job.prefix}/chains/${job.chain}/${job.backup}/manifest.json` : undefined, skipped: done ? [{ name: 'data', reason: 'a file-backed disk is not tracked' }] : [] }); return true; }
    const cbtStart = (kind, vm, b, extra = {}) => { const id = uuid(900 + st.sets++); const fail = b.target?.type === 's3' && b.target.secretAccessKey === 'wrong'; st.jobs.set(id, { id, kind, vm, t0: now(), fail, prefix: b.prefix, chain: b.chainId, backup: b.backupId ?? b.backup_id, ...extra }); return { id, kind, vmId: vm, state: 'running', phase: 'preparing', bytesDone: 0, bytesTotal: 0, createdAt: iso(now()) }; };
    if (p === '/v1/cbt/synthesize' && method === 'POST') { readBody((b) => (b.backupId ? j(cbtStart('synthesize', null, b), 202) : j({ error: 'backupId is required' }, 400))); return true; }
    if (p === '/v1/cbt/delete' && method === 'POST') { readBody((b) => j({ deleted: b.manifestKeys.slice(0, 1), notFound: b.manifestKeys.slice(1), retentionHeld: [] })); return true; }
    if ((m = p.match(/^\/v1\/backups\/([^/]+)\/root$/))) { res.writeHead(200, { 'content-type': 'application/octet-stream' }); res.end('x'); return true; }

    // ---- per machine ---------------------------------------------------------------------------------------------------------
    if (!(m = p.match(/^\/v1\/vms\/([^/]+)\/(.+)$/)) && !(m = p.match(/^\/v1\/vms\/([^/]+)()$/))) return false;
    const id = m[1];
    const sub = m[2] ?? '';
    const vm = byId(id);
    if (!vm) return false;
    if (method === 'PATCH' && sub === '') { readBody((b) => { if (b.name && vms.some((x) => x.name === b.name && x.id !== id)) return j({ error: `a machine named ${b.name} already exists` }, 409); if (b.name) vm.name = b.name; for (const [k, v] of Object.entries(b.labels ?? {})) { if (v === null) delete vm.labels[k]; else vm.labels[k] = v; } j(vm); }); return true; }
    if (sub === '') return false;

    const ok204 = () => { res.writeHead(204); res.end(); };
    const needRunning = () => { if (vm.status !== 'running') { j({ error: `VM ${vm.name} is not running (status: ${vm.status})` }, 409); return true; } return false; };
    const power = { start: 'running', restart: 'running', pause: 'paused', resume: 'running', kill: 'stopped', hibernate: 'stopped' };
    if (method === 'POST' && power[sub]) { if (sub === 'hibernate' && needRunning()) return true; vm.status = power[sub]; if (sub === 'hibernate') vm.hibernation = { dir: `/var/lib/fluxvm/hibernation/${id}`, saved_at: iso(now()) }; if (sub === 'start') delete vm.hibernation; j(vm); return true; }
    if (sub === 'hibernation' && method === 'DELETE') { delete vm.hibernation; j(vm); return true; }
    if (sub === 'freeze' && method === 'POST') { st.frozen.add(id); ok204(); return true; }
    if (sub === 'thaw' && method === 'POST') { st.frozen.delete(id); ok204(); return true; }
    if (sub === 'frozen') { j({ frozen: st.frozen.has(id) }); return true; }
    if (sub === 'start-from-snapshot' && method === 'POST') { readBody((b) => { if (!b.tag) return j({ error: 'tag is required' }, 400); const op = { id: uuid(500 + st.ops.length), vm_id: id, op: 'start-from-snapshot', tag: b.tag, state: 'running', started_at: iso(now()) }; st.ops.push(op); setTimeout(() => { op.state = 'succeeded'; op.finished_at = iso(now()); vm.status = 'running'; }, 2500); j({ operation: op }, 202); }); return true; }
    if (sub === 'operations') { j({ items: st.ops.filter((o) => o.vm_id === id).concat([{ id: uuid(400), vm_id: id, op: 'snapshot', tag: 'before-upgrade', state: 'succeeded', started_at: iso(now() - 3.6e6), finished_at: iso(now() - 3.59e6) }, { id: uuid(401), vm_id: id, op: 'restore-backup', tag: 'web-01-20261021', state: 'failed', started_at: iso(now() - 8e6), finished_at: iso(now() - 7.9e6), error: 'the machine must be stopped to restore a backup' }]) }); return true; }
    if (sub === 'fork/plan' && method === 'POST') { readBody((b) => (vm.status !== 'running' ? j({ ok: false, count: b.count, parallelism: 1, refusals: [{ code: 'not_running', reason: 'the parent is not running' }], predicted: { extra_rss_mib_low: 0, extra_rss_mib_high: 0, extra_rss_basis: 'n/a', disk_logical_bytes_each: null, est_total_ms: null, est_basis: null, host_available_mib: null, host_available_after_low_mib: null, host_available_after_high_mib: null } }) : j({ ok: true, count: b.count, parallelism: Math.min(b.count, 8), refusals: [], predicted: { extra_rss_mib_low: 90 * b.count, extra_rss_mib_high: 260 * b.count, extra_rss_basis: 'measured copy-on-write of the parent', disk_logical_bytes_each: 21474836480, est_total_ms: 380 * b.count, est_basis: 'recent forks on this host', host_available_mib: 41200, host_available_after_low_mib: 41110, host_available_after_high_mib: 40940 } }))); return true; }
    if (sub === 'fork' && method === 'POST') { readBody((b) => { if (needRunning()) return; const items = Array.from({ length: b.count }, (_, i) => ({ id: uuid(600 + i), name: `${b.name_prefix || vm.name + '-fork'}-${i + 1}` })); j({ items, elapsed_ms: 380 * b.count, fork: { total_ms: 380 * b.count, parallelism: 1, children: [] } }, 201); }); return true; }
    if (sub === 'resources' && method === 'POST') { readBody((b) => (b.io_weight > 10000 ? j({ error: 'io_weight must be 1-10000' }, 400) : ok204())); return true; }
    if (sub === 'hotplug/cpu' && method === 'POST') { readBody((b) => { if (needRunning()) return; vm.request.vcpus += b.add_vcpus; j({ vcpus: vm.request.vcpus }); }); return true; }
    if (sub === 'hotplug/memory' && method === 'POST') { readBody((b) => { if (needRunning()) return; vm.request.memory_mib += b.add_memory_mib; j({ memory_mib: vm.request.memory_mib }); }); return true; }
    if (sub === 'hotplug/nic' && method === 'POST') { readBody((b) => (b.bridge === 'nobr' ? j({ error: 'bridge nobr does not exist on this host' }, 400) : ok204())); return true; }
    if (sub === 'hotplug/nic/unplug' && method === 'POST') { ok204(); return true; }
    if (sub === 'hotplug/share' && method === 'POST') { readBody((b) => (needRunning() ? null : j({ tag: 'share0' }))); return true; }
    if (sub === 'network/forwards' && method === 'PUT') { readBody((b) => { vm.request.network = { ...vm.request.network, forwards: b.forwards }; j({ forwards: b.forwards, applied_live: vm.status === 'running' }); }); return true; }
    if (sub === 'balloon') { if (vm.status !== 'running') { j({ error: 'the VM is not running' }, 409); return true; } if (method === 'POST') { readBody((b) => { st.balloon.set(id, b.balloon_mib); j({ memory_mib: vm.request.memory_mib, target_mib: b.balloon_mib, actual_mib: Math.round(b.balloon_mib * 0.6) }); }); return true; } const t = st.balloon.get(id) ?? 0; j({ memory_mib: vm.request.memory_mib, target_mib: t, actual_mib: Math.round(t * 0.6) }); return true; }
    if (sub === 'memory') { if (needRunning()) return true; j({ vm_id: id, configured_mib: vm.request.memory_mib, usage: { rss_kib: 1310720, pss_kib: 1245184, private_kib: 1200000, shared_kib: 110720, swap_kib: 0 }, balloon: { memory_mib: vm.request.memory_mib, target_mib: st.balloon.get(id) ?? 0, actual_mib: 0 }, guest: { total_mib: vm.request.memory_mib, free_mib: 640, available_mib: 1100, last_update: Math.floor(now() / 1000) } }); return true; }
    if (sub === 'cpuset') { j({ cpus: [2, 3, 4, 5] }); return true; }
    if (sub === 'numa') { j({ nodes: [{ host_node: 0, vcpus: [0, 1], memory_mib: 2048 }], vcpus: [{ vcpu: 0, thread_id: 4101, host_node: 0, host_cpus: [2] }, { vcpu: 1, thread_id: 4102, host_node: 0, host_cpus: [3] }], memdevs: [] }); return true; }
    if (sub === 'pressure') { j({ cpu_some: { avg10: 1.2, avg60: 0.8, avg300: 0.4, total: 91234 }, memory_some: { avg10: 0, avg60: 0, avg300: 0, total: 0 }, memory_full: null, io_some: { avg10: 4.5, avg60: 2.1, avg300: 1.0, total: 1234567 }, io_full: { avg10: 0.3, avg60: 0.1, avg300: 0, total: 22222 } }); return true; }
    if (sub === 'instancetype') { if (vm.name === 'db-01' || vm.name === 'web-01') { j({ resolved_at: iso(now() - 8e7), instancetype: { name: 'm.large', version: 1, builtin: true, spec: { cpu: { guest: 4 }, memory: { guest_mib: 8192 } } }, preference: { name: 'linux-server', builtin: true, spec: {} }, applied: ['vcpus', 'memory_mib'], skipped: [{ field: 'disk', reason: 'the request names a disk size' }] }); return true; } j({ error: `VM ${id} was not created from an instancetype or preference` }, 404); return true; }
    if ((m = sub.match(/^disks\/([^/]+)\/throttle$/)) && method === 'PUT') { readBody((b) => j({ name: m[1], throttle: b.throttle })); return true; }
    if ((m = sub.match(/^cdroms\/([^/]+)\/eject$/)) && method === 'POST') { const c = vm.request.cdroms?.find((x) => x.name === m[1]); if (!c) { j({ error: `cdrom "${m[1]}" not found` }, 400); return true; } c.path = ''; j(vm); return true; }

    if (sub === 'branches' && method === 'GET') { j({ branches: [] }); return true; }
    // ---- snapshots, backups, branches, CBT -------------------------------------------------------------------------------------
    if (sub === 'restore-backup' && method === 'POST') { readBody((b) => { if (vm.status !== 'stopped') return j({ error: 'the machine must be stopped to restore a backup' }, 409); const op = { id: uuid(550 + st.ops.length), vm_id: id, op: 'restore-backup', tag: b.name, state: 'running', started_at: iso(now()) }; st.ops.push(op); setTimeout(() => { op.state = 'succeeded'; op.finished_at = iso(now()); j({ vm_id: id, backup: b.name, restored: ['root'], skipped: [] }); }, 1500); }); return true; }
    if (sub === 'cbt-backup' && method === 'POST') { readBody((b) => { if (!b.prefix || !b.chainId) return j({ error: 'prefix and chainId are required' }, 400); if (b.mode === 'incremental' && !b.parent) return j({ error: 'an incremental backup needs a parent' }, 400); j(cbtStart('backup', id, b), 202); }); return true; }
    if (sub === 'cbt-restore' && method === 'POST') { readBody((b) => { if (vm.status === 'running') return j({ error: 'the machine must be stopped to restore into it' }, 409); j(cbtStart('restore', id, b), 202); }); return true; }

    // ---- guest ----------------------------------------------------------------------------------------------------------------
    const guest = /^(guest|qga)\//.test(sub);
    if (guest && (vm.status !== 'running' || !vm.request.qga?.enabled)) { j({ error: !vm.request.qga?.enabled ? 'QGA not enabled for this VM (set qga.enabled in the create spec)' : `guest operations need a running VM (status: ${vm.status})` }, 409); return true; }
    if (sub === 'guest/info') { j({ os: { id: 'ubuntu', name: 'Ubuntu', 'pretty-name': 'Ubuntu 24.04.1 LTS', version: '24.04', 'version-id': '24.04', 'kernel-release': '6.8.0-45-generic', machine: 'x86_64' }, host_name: 'web-01', time_ns: now() * 1e6, users: [{ user: 'ubuntu', 'login-time': now() / 1000 - 3600 }], filesystems: [{ name: '/dev/vda1', mountpoint: '/', type: 'ext4', 'used-bytes': 6.1e9, 'total-bytes': 2.0e10 }, { name: '/dev/vdb', mountpoint: '/data', type: 'xfs', 'used-bytes': 1.0e9, 'total-bytes': 1.0e11 }], vcpus: [], errors: {} }); return true; }
    if (sub === 'qga/network-interfaces') { j([{ name: 'lo', 'hardware-address': '00:00:00:00:00:00', 'ip-addresses': [{ 'ip-address': '127.0.0.1', 'ip-address-type': 'ipv4', prefix: 8 }] }, { name: 'enp0s3', 'hardware-address': '52:54:00:12:34:56', 'ip-addresses': [{ 'ip-address': '10.0.2.15', 'ip-address-type': 'ipv4', prefix: 24 }, { 'ip-address': 'fe80::5054:ff:fe12:3456', 'ip-address-type': 'ipv6', prefix: 64 }] }]); return true; }
    if (sub === 'qga/ping') { j({ ok: true }); return true; }
    if (sub === 'qga/exec') { readBody((b) => (b.path === '/bin/false' ? j({ exit_code: 1, stdout: '', stderr: 'exited with status 1\n' }) : j({ exit_code: 0, stdout: b.powershell ? 'Windows PowerShell\n' : 'Linux web-01 6.8.0-45-generic #45-Ubuntu SMP x86_64 GNU/Linux\n', stderr: '' }))); return true; }
    if (sub === 'qga/fsfreeze' && method === 'POST') { st.fs.add(id); j({ frozen: 2 }); return true; }
    if (sub === 'qga/fsthaw' && method === 'POST') { st.fs.delete(id); j({ thawed: 2 }); return true; }
    if (sub === 'qga/fsfreeze-status') { j({ status: st.fs.has(id) ? 'frozen' : 'thawed' }); return true; }
    if (sub === 'qga/firewall/open' || sub === 'qga/firewall/close') { readBody(() => j({ exit_code: 0, stdout: 'Ok.\n', stderr: '' })); return true; }
    if (sub === 'guest/time-sync' && method === 'POST') { readBody((b) => j({ ok: true, mode: b.mode ?? 'host', time_ns: b.mode === 'rtc' ? null : now() * 1e6 })); return true; }
    if (sub === 'guest/password' && method === 'POST') { readBody((b) => (!b.password ? j({ error: 'password must not be empty' }, 400) : ok204())); return true; }
    if (sub === 'guest/ssh-keys' || sub === 'guest/ssh-keys/remove') { if (method === 'GET') { j({ keys: ['ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl you@laptop'] }); return true; } readBody(() => ok204()); return true; }

    // ---- security and access ---------------------------------------------------------------------------------------------------
    if (sub === 'attest') { j({ class: 'software', profile: 'standard', hardware_attestation: false, image_sha256: 'a3f1c9d2e4b57788aabbccdd00112233445566778899aabbccddeeff00112233', firmware_sha256: null, kernel_sha256: '9e8d7c6b5a4f33221100ffee00112233445566778899aabbccddeeff00112233', catalog_signed: true, secure_boot: true, vtpm_attached: false, pcrs: {}, notes: ['No hardware root of trust on this host: the measurements are the daemon\'s own.'] }); return true; }
    if (sub === 'secrets/release' && method === 'POST') { j({ released: false, secret: null, reason: 'the machine has no measurement policy' }); return true; }
    if (sub === 'guard') { j({ configured: true, kernel_policy_present: true, expired_packs: ['cve-2026-1010'], state: { mode: 'enforce', exec_allow: 14, packs: 3 } }); return true; }
    if (sub === 'signin') { const s = st.signin.get(id); if (method === 'GET') { j(s ? { configured: true, username: s.username } : { configured: false }); return true; } if (method === 'PUT') { readBody((b) => { st.signin.set(id, { username: b.username }); j({ configured: true, username: b.username }); }); return true; } if (method === 'DELETE') { j({ deleted: st.signin.delete(id) }); return true; } if (method === 'POST') { readBody(() => (vm.status !== 'running' ? j({ error: 'the machine is not running' }, 409) : j({ ok: true }))); return true; } }
    if (sub === 'usernet/policy') { if (method === 'GET') { j(st.usernet); return true; } readBody((b) => { for (const [k, v] of Object.entries(b)) st.usernet[k] = v; j(st.usernet); }); return true; }
    if (sub === 'vz/usb') { j({ items: [] }); return true; }
    if (sub === 'vz/usb/physical') { if (method === 'GET') { j({ items: [{ registry_id: '4294971234', description: 'SanDisk Ultra' }, { registry_id: '4294972001' }] }); return true; } readBody((b) => (typeof b.registry_id !== 'number' ? j({ error: 'invalid body: registry_id must be a number' }, 422) : j({ uuid: `usb-${b.registry_id}` }))); return true; }
    if (sub === 'vz/attestation') { j({ schema: 1, vm: vm.name, host_key: 'a1b2c3d4e5f60718', config_sha256: '0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0', signature: '3045022100aa55…', signed_at: iso(now() - 6e5) }); return true; }

    // ---- advanced --------------------------------------------------------------------------------------------------------------------
    if (sub === 'diagnostics' && method === 'POST') { readBody((b) => { if (st.diag.some((d) => d.vm_id === id && d.state === 'running')) return j({ error: 'a diagnostics bundle is already being collected for this VM' }, 409); const token = (0xabc000 + st.diag.length).toString(16).padStart(16, '0'); const d = { token, vm_id: id, state: 'running', created_at: iso(now()), request: b, sections: [], size_bytes: 0, sha256: '' }; st.diag.push(d); setTimeout(() => { d.state = 'done'; d.finished_at = iso(now()); d.size_bytes = 3.4e6; d.sha256 = 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'; d.sections = [{ name: 'qmp.json', ok: true, bytes: 12000 }, { name: 'cgroup.txt', ok: true, bytes: 2100 }, { name: 'pcap', ok: !b.pcap_seconds ? false : true, error: !b.pcap_seconds ? 'not requested' : null, bytes: b.pcap_seconds ? 3.3e6 : 0 }]; if (b.memory_dump) d.memory_dump = { path: `/var/lib/fluxvm/diagnostics/${id}/${token}/memory.elf`, format: 'elf', size_bytes: vm.request.memory_mib * 1048576, sha256: 'ab', paused_ms: 840 }; }, 2200); j(d, 202); }); return true; }
    if (sub === 'diagnostics') { if (!admin) return false; j({ items: st.diag.filter((d) => d.vm_id === id) }); return true; }
    if ((m = sub.match(/^diagnostics\/([^/]+)(\/bundle)?$/))) { const d = st.diag.find((x) => x.token === m[1]); if (!d) { j({ error: 'no such diagnostics bundle' }, 404); return true; } if (m[2]) { res.writeHead(200, { 'content-type': 'application/gzip' }); res.end('bundle'); return true; } if (method === 'DELETE') { st.diag = st.diag.filter((x) => x !== d); ok204(); return true; } j(d); return true; }
    if (sub === 'migration/tune' && method === 'POST') { readBody((b) => j({ phase: 'active', status: 'active', ram_transferred: 1.2e9, ram_total: 2.1e9, ...b })); return true; }
    if (sub === 'migration/finish' && method === 'POST') { j({ error: `migration of ${id} has not completed (phase Active); wait for it or cancel it` }, 409); return true; }
    if (sub === 'vz/attestation') return false;
    return false;
  };
}
