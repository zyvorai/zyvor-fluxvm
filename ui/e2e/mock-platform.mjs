// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// MOCK DATA, TEST ONLY. The Platform, Network and Host routes of the node mock (e2e/mock-node.mjs): host hardware, storage, mediated
// devices, netobs flows/history/capture, the remaining network and kube/k3s routes. Invented, but shaped like the daemon's replies
// (crates/fluxvm-api/src), including the refusals the daemon gives, so the pages' error states can be driven. `platform(req, u, j, body, st)`
// answers a request and returns true, or returns false for a route that is not its own.
const nowUs = () => Date.now() * 1000;
const iso = (ago = 0) => new Date(Date.now() - ago).toISOString();

export function createState() {
  return {
    gpus: [
      { bdf: '0000:41:00.0', vendor_id: 0x10de, device_id: 0x2684, vendor: 'NVIDIA', class_id: 0x30000, driver: 'nvidia', iommu_group: 28, iommu_members: ['0000:41:00.0', '0000:41:00.1'], group_bound_to_vfio: false, group_held: false, numa_node: 0 },
      { bdf: '0000:81:00.0', vendor_id: 0x10de, device_id: 0x2204, vendor: 'NVIDIA', class_id: 0x30000, driver: 'vfio-pci', iommu_group: 62, iommu_members: ['0000:81:00.0'], group_bound_to_vfio: true, group_held: true, numa_node: 1 },
      { bdf: '0000:c1:00.0', vendor_id: 0x1002, device_id: 0x744c, vendor: 'AMD', class_id: 0x30000, driver: 'amdgpu', iommu_group: null, iommu_members: [], group_bound_to_vfio: false, group_held: false, numa_node: 1 },
    ],
    mdev: {
      parents: [{ parent: '0000:41:00.0', pci: true, vendor_id: 0x10de, device_id: 0x2684, numa_node: 0, types: [{ id: 'nvidia-558', name: 'NVIDIA L40-12Q', device_api: 'vfio-pci', available_instances: 2, framebuffer_mib: 12288 }, { id: 'nvidia-559', name: 'NVIDIA L40-24Q', device_api: 'vfio-pci', available_instances: 0, framebuffer_mib: 24576 }] }],
      instances: [{ uuid: '6b2f7b0e-2f0a-4a77-9a3e-0d5f5e9f1c11', parent: '0000:41:00.0', type_id: 'nvidia-558', iommu_group: 91, allocated: true, held: false }, { uuid: '0c9d52b3-8a5e-4a2b-8d36-5a4f2c8e7b21', parent: '0000:41:00.0', type_id: 'nvidia-558', iommu_group: 92, allocated: false, held: false }],
    },
    ipsw: { url: 'https://updates.example.invalid/UniversalMac_26.1_Restore.ipsw', build_version: '25B78', os_version: '26.1', supported: true, min_cpus: 4, min_memory_bytes: 8589934592, downloaded: false },
    capture: [],
    ops: [],
    opSeq: 0,
    dns: 0,
    remote: new Set(),
  };
}

const GiB = 1073741824;
const usage = (g) => ({ allocated_bytes: Math.round(g * GiB), logical_bytes: Math.round(g * 1.6 * GiB), files: 12 });
const storage = () => ({
  volume: { path: '/var/lib/fluxvm', total_bytes: 1000 * GiB, free_bytes: 212 * GiB },
  vms: [
    { vm_id: 'vm-1', name: 'db-01', status: 'running', disk: usage(64.2), other: usage(3.1) },
    { vm_id: 'vm-0', name: 'web-01', status: 'running', disk: usage(18.4), other: usage(1.2) },
    { vm_id: 'vm-2', name: 'edge-demo', status: 'stopped', disk: usage(4.8), other: usage(0.2) },
  ],
  branches: [{ id: 'br-1', name: 'golden', usage: usage(9.7) }, { id: 'br-2', name: 'after-deploy', usage: usage(2.3) }],
  images: usage(31.5),
  state_dir: usage(151),
  note: 'Blocks shared with copy-on-write clones are counted in every clone, so the items can add up to more than the volume holds. Free space is the truth about what remains.',
});

const flows = () => [
  { id: 1, vm_id: 'vm-0', network: 'default', nic: 'eth0', mac: '52:54:00:aa:bb:01', proto: 'tcp', client: { ip: '10.0.2.15', port: 51334 }, server: { ip: '140.82.112.3', port: 443 }, direction: 'outbound', oriented: 'observed', first_seen_us: nowUs() - 8e6, last_seen_us: nowUs() - 1e6, duration_us: 7e6, packets_c2s: 41, packets_s2c: 52, bytes_c2s: 6200, bytes_s2c: 91000, verdict: 'allowed', app: 'tls', sni: 'github.com', dns_queries: 1 },
  { id: 2, vm_id: 'vm-1', network: 'default', nic: 'eth0', mac: '52:54:00:aa:bb:02', proto: 'udp', client: { ip: '10.0.2.16', port: 40021 }, server: { ip: '1.1.1.1', port: 53 }, direction: 'outbound', oriented: 'first_packet', first_seen_us: nowUs() - 5e6, last_seen_us: nowUs() - 4e6, duration_us: 1e6, packets_c2s: 2, packets_s2c: 2, bytes_c2s: 140, bytes_s2c: 300, verdict: 'allowed', app: 'dns', dns_queries: 1 },
  { id: 3, vm_id: 'vm-0', network: 'default', nic: 'eth0', mac: '52:54:00:aa:bb:01', proto: 'tcp', client: { ip: '10.0.2.15', port: 51400 }, server: { ip: '203.0.113.9', port: 25 }, direction: 'outbound', oriented: 'observed', first_seen_us: nowUs() - 3e6, last_seen_us: nowUs() - 2e6, duration_us: 1e6, packets_c2s: 3, packets_s2c: 0, bytes_c2s: 180, bytes_s2c: 0, verdict: 'denied', drop_reason: 'egress policy: tcp/25 not allowed', dropped_packets: 3 },
  { id: 4, vm_id: 'vm-1', network: 'default', nic: 'eth0', mac: '52:54:00:aa:bb:02', proto: 'tcp', client: { ip: '10.0.2.22', port: 33000 }, server: { ip: '10.0.2.16', port: 5432 }, direction: 'inbound', oriented: 'observed', first_seen_us: nowUs() - 9e6, last_seen_us: nowUs() - 6e5, duration_us: 8e6, packets_c2s: 900, packets_s2c: 880, bytes_c2s: 410000, bytes_s2c: 2200000, verdict: 'allowed', app: 'postgres' },
];
const history = () => ({
  schema: 1, enabled: true,
  windows: [3, 2, 1, 0].map((i) => ({ start_us: nowUs() - (i + 1) * 3e7, end_us: nowUs() - i * 3e7, rows: [
    { vm_id: 'vm-0', peer: '140.82.112.3', port: 443, proto: 'tcp', direction: 'outbound', red: { flows: 4 + i, packets: 400, bytes: 912000 + i * 1000, drops: 0, dns_queries: 1 } },
    { vm_id: 'vm-1', peer: '1.1.1.1', port: 53, proto: 'udp', direction: 'outbound', red: { flows: 9, packets: 18, bytes: 2400, drops: i === 1 ? 2 : 0, dns_queries: 9 } },
  ] })),
});

export async function platform(req, u, j, readBody, st, res) {
  const p = u.pathname;
  const m = req.method;
  let r;
  // ---- host ----
  if (p === '/v1/host/storage' && m === 'GET') return j(storage()), true;
  if (p === '/v1/host/gpus' && m === 'GET') return j({ items: st.gpus }), true;
  if (p === '/v1/host/gpus/preflight') return j({ iommu_enabled: true, vfio_pci_loaded: true, gpu_count: st.gpus.length, issues: ['0000:41:00.0 may drive the console'] }), true;
  if (p === '/v1/host/gpus/health') return j({ items: [{ bdf: '0000:41:00.0', status: 'ok', temp_c: 54, util_pct: 3, mem_used_mib: 410 }] }), true;
  if ((p === '/v1/host/gpus/bind' || p === '/v1/host/gpus/release') && m === 'POST') {
    const b = await readBody();
    const g = st.gpus.find((x) => x.bdf === b.bdf);
    if (!g) return j({ error: `invalid PCI BDF ${JSON.stringify(b.bdf)}` }, 400), true;
    if (p.endsWith('bind') && g.iommu_group == null) return j({ error: `PCI device ${g.bdf} has no IOMMU group` }, 400), true;
    if (p.endsWith('release') && g.group_held) return j({ error: `IOMMU group ${g.iommu_group} is still held; stop/delete the QEMU VM before release` }, 409), true;
    g.group_bound_to_vfio = p.endsWith('bind'); g.driver = g.group_bound_to_vfio ? 'vfio-pci' : 'nvidia';
    return j(p.endsWith('bind') ? { bdf: g.bdf, iommu_group: g.iommu_group, members: g.iommu_members, previous_drivers: { [g.bdf]: 'nvidia' } } : g), true;
  }
  if (p === '/v1/host/mdev' && m === 'GET') return j(st.mdev), true;
  if (p === '/v1/host/mdev' && m === 'POST') {
    const b = await readBody();
    const par = st.mdev.parents.find((x) => x.parent === b.parent);
    const ty = par?.types.find((x) => x.id === b.type);
    if (!ty) return j({ error: `no such mediated-device type ${b.type} on ${b.parent}` }, 400), true;
    if (ty.available_instances < 1) return j({ error: `${b.parent} has no ${b.type} instance available` }, 409), true;
    ty.available_instances -= 1;
    const inst = { uuid: b.uuid ?? 'aaaaaaaa-0000-4000-8000-' + String(st.mdev.instances.length).padStart(12, '0'), parent: b.parent, type_id: b.type, iommu_group: 100 + st.mdev.instances.length, allocated: false, held: false };
    st.mdev.instances.push(inst);
    return j(inst, 201), true;
  }
  if ((r = p.match(/^\/v1\/host\/mdev\/([^/]+)$/)) && m === 'DELETE') {
    const i = st.mdev.instances.findIndex((x) => x.uuid === r[1]);
    if (i >= 0 && st.mdev.instances[i].allocated) return j({ error: `mdev ${r[1]} is listed by a VM` }, 409), true;
    if (i >= 0) { const x = st.mdev.instances.splice(i, 1)[0]; const t = st.mdev.parents.find((q) => q.parent === x.parent)?.types.find((q) => q.id === x.type_id); if (t) t.available_instances += 1; }
    res.writeHead(204); res.end(); return true;
  }
  if (p === '/v1/host/overview') return j({ daemon: { version: '0.4.41', uptime_seconds: 93600 }, host: { os_version: '26.1', cpu_count: 12, memory_total_mib: 65536, memory_available_mib: 41200, memory_pressure: 'normal', nested_virtualization: true, rosetta: 'installed' }, vms: { total: 6, by_status: { running: 3, stopped: 1, paused: 1, failed: 1 }, by_backend: { vz: 2, qemu: 4 } }, branches: 2, usage: [{ vm_id: 'vm-3', name: 'build-mac', status: 'paused', cpu_seconds_total: 812.4, rss_bytes: 3.2e9, service_attributed: false }], helpers: { runner: true, switch: true, blockd: true, usernet: false }, networking: { vm_networking_entitlement: false, netobs_enabled: true } }), true;
  if (p === '/v1/host/apple') return j({ chip: 'Apple M3 Max', os_version: '26.1', nested_virtualization: true, rosetta: 'installed', vm_networking_entitlement: false }), true;
  if (p === '/v1/host/apple/capabilities') return j({ os_version: '26.1', probed: true, items: [{ feature: 'nested virtualization', supported: true, note: 'M3 or later, macOS 15+', min_macos: 15, available_here: true, reason: null }, { feature: 'bridged networking', supported: true, note: 'needs com.apple.vm.networking', min_macos: 14, available_here: false, reason: 'needs a runner signed with com.apple.vm.networking; use the usernet gateway or private networks instead' }, { feature: 'Linux Rosetta', supported: true, note: 'x86-64 Linux apps', min_macos: 13, available_here: true, reason: null }, { feature: 'USB passthrough of physical devices', supported: false, note: 'not offered by Virtualization.framework', min_macos: 14, available_here: false, reason: 'not offered by Virtualization.framework' }] }), true;
  if (p === '/v1/host/apple/ipsw' && m === 'GET') return j({ ...st.ipsw, ...(st.ipsw.downloaded ? { path: '/var/lib/fluxvm/images/macos-25B78.ipsw' } : {}) }), true;
  if (p === '/v1/host/apple/ipsw' && m === 'POST') { st.ipsw.downloaded = true; return j({ ...st.ipsw, path: '/var/lib/fluxvm/images/macos-25B78.ipsw' }), true; }
  if (p === '/v1/vznets') return j({ items: [{ name: 'lab-net', mode: 'host-only', cidr: '192.168.200.0/24' }] }), true;
  if (p === '/v1/host/infer') return j({ running: false, reason: 'no host model server is listening' }), true;
  // ---- netobs and the network ----
  if (p === '/v1/netobs/flows') {
    let items = flows();
    const q = u.searchParams;
    if (q.get('proto')) items = items.filter((f) => f.proto === q.get('proto'));
    if (q.get('port')) items = items.filter((f) => String(f.server.port) === q.get('port') || String(f.client.port) === q.get('port'));
    if (q.get('verdict')) items = items.filter((f) => f.verdict === q.get('verdict'));
    if (q.get('vm')) items = items.filter((f) => f.vm_id === q.get('vm'));
    if (q.get('host') && !/^[0-9a-f:.]+$/i.test(q.get('host'))) return j({ error: 'Failed to deserialize query string: invalid IP address syntax' }, 400), true;
    return j({ schema: 1, enabled: true, items }), true;
  }
  if (p === '/v1/netobs/history') return j(history()), true;
  if (p === '/v1/netobs/capture' && m === 'GET') return j({ schema: 1, enabled: true, sessions: st.capture }), true;
  if (p === '/v1/netobs/capture' && m === 'POST') {
    const b = await readBody();
    const f = b.filter ?? {};
    if (!f.host && !f.port && !f.proto) return j({ error: 'a capture needs at least one of host, port or proto: whole-NIC capture is refused' }, 400), true;
    if (st.capture.some((c) => c.vm === b.vm)) st.capture = st.capture.filter((c) => c.vm !== b.vm);
    st.capture.push({ vm: b.vm, filter: { host: f.host ?? null, port: f.port ?? null, proto: f.proto ?? null }, active: true, started_us: nowUs(), expires_us: nowUs() + (b.ttl_secs ?? 60) * 1e6, snaplen: 256, packets: 1280, bytes: 412000, matched: 1280, overwritten: 0 });
    return j({ vm: b.vm, enabled: true, ttl_secs: b.ttl_secs ?? 60, filter: f }), true;
  }
  if (p === '/v1/netobs/capture' && m === 'DELETE') {
    const vm = u.searchParams.get('vm');
    if (!st.capture.some((c) => c.vm === vm)) return j({ error: 'no capture session for that VM' }, 404), true;
    st.capture = st.capture.filter((c) => c.vm !== vm);
    res.writeHead(204); res.end(); return true;
  }
  if (p === '/v1/network/observe') return j({ datapath: 'nftables', endpoints: 4, identities: 3, programs_loaded: 6, forwarded: 18342, dropped: 17 }), true;
  if (p === '/v1/network/hubble/flows') return j({ items: [{ time: iso(2000), verdict: 'FORWARDED', ip: { source: '10.0.2.15', destination: '140.82.112.3' }, l4: { protocol: 'TCP', destination_port: 443 }, summary: 'TCP Flags: SYN' }, { time: iso(4000), verdict: 'DROPPED', drop_reason_desc: 'POLICY_DENIED', ip: { source: '10.0.2.15', destination: '203.0.113.9' }, l4: { protocol: 'TCP', destination_port: 25 }, summary: 'TCP Flags: SYN' }] }), true;
  if ((r = p.match(/^\/v1\/network\/vnets\/(\d+)$/)) && m === 'GET') return j({ config: { vni: Number(r[1]), cidr: '10.20.0.0/24', gateway: '10.20.0.1', uplink: 'eth0', snat_address: '203.0.113.5', floating_ips: [{ address: '198.51.100.7', ip: '10.20.0.5' }], endpoints: [] }, local_endpoints: ['10.20.0.5', '10.20.0.6'], remote_endpoints: 3, gateway_mac: '02:00:00:00:00:01' }), true;
  if ((r = p.match(/^\/v1\/network\/groups\/([^/]+)$/)) && m === 'GET') return j({ name: decodeURIComponent(r[1]), labels: ['role=web'], identity: 1001, priority: 10, description: 'front-end tier', policy: { default_allow: false, allow_cidrs: ['10.0.0.0/16'], allow_ports: ['tcp/443', 'udp/53'] } }), true;
  if ((r = p.match(/^\/v1\/network\/cnp\/([^/]+)$/)) && m === 'GET') return j({ apiVersion: 'cilium.io/v2', kind: 'CiliumNetworkPolicy', metadata: { name: decodeURIComponent(r[1]), namespace: 'default' }, spec: { endpointSelector: { matchLabels: { role: 'web' } }, egress: [{ toFQDNs: [{ matchName: 'github.com' }] }] } }), true;
  if (p === '/v1/network/ipcache/remote' && m === 'POST') { const b = await readBody(); if (!Array.isArray(b.cidrs) || !b.cidrs.length) return j({ error: 'cidrs must not be empty' }, 400), true; st.remote.add(b.identity); return j({ identity: b.identity, upserted: b.cidrs.length }), true; }
  if ((r = p.match(/^\/v1\/network\/ipcache\/remote\/(\d+)$/)) && m === 'DELETE') { const had = st.remote.delete(Number(r[1])); return j({ identity: Number(r[1]), deleted: had ? 1 : 0 }), true; }
  if (p === '/v1/network/refresh-dns' && m === 'POST') { st.dns += 1; return j({ refreshed: st.dns % 2 ? 1 : 0 }), true; }
  if (p === '/v1/egress/nftables') { res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' }); res.end('table inet fluxvm_egress {\n  chain output {\n    type nat hook output priority -100; policy accept;\n    meta skuid != "fluxvm" tcp dport { 80, 443 } redirect to :18080\n  }\n}\n'); return true; }
  // ---- k3s and kube ----
  if (p === '/v1/k3s-ops' && m === 'GET') return j({ schema: 1, ops: st.ops.map(opView).reverse() }), true;
  if ((r = p.match(/^\/v1\/k3s-ops\/([^/]+)$/))) { const o = st.ops.find((x) => x.id === r[1]); return o ? j(opView(o)) : j({ error: 'there is no such operation (the daemon forgets finished ones when it restarts)' }, 404), true; }
  if ((r = p.match(/^\/v1\/k3s\/([^/]+)\/(upgrade|nodes\/add)$/)) && m === 'POST') {
    const b = await readBody();
    const kind = r[2] === 'upgrade' ? 'upgrade' : 'node-add';
    if (st.ops.some((o) => o.cluster === r[1] && o.state === 'running')) return j({ error: 'another operation is running on this cluster\n  more: fluxctl explain KUBE_OP_BUSY' }, 409), true;
    if (b.confirm !== r[1]) return j({ error: `type the cluster name to confirm (${r[1]})` }, 400), true;
    const o = { id: `op-${++st.opSeq}`, cluster: r[1], kind, state: 'running', command: kind === 'upgrade' ? `fluxctl kube upgrade ${r[1]}` : `fluxctl kube node add ${r[1]}`, lines: ['backing up the cluster'], error: null, explain: null, t0: Date.now(), polls: 0 };
    st.ops.push(o);
    return j(opView(o)), true;
  }
  if ((r = p.match(/^\/v1\/k3s\/([^/]+)\/nodes\/([^/]+)\/remove$/)) && m === 'POST') return j({ error: `removing a node is not automatic yet. Steps:\n  1. kubectl drain ${r[2]}\n  2. kubectl delete node ${r[2]}\n  3. fluxctl stop ${r[2]}` }, 422), true;
  if ((r = p.match(/^\/v1\/k3s\/([^/]+)\/backups(\/schedule)?$/)) && m === 'POST') { const b = await readBody(); if (r[2]) { if (b.every_hours != null && (b.every_hours < 1 || b.every_hours > 720)) return j({ error: 'every must be between 1 hour and 30 days' }, 400), true; return j({ enabled: b.enabled ?? true, every_hours: b.every_hours ?? 24, keep: b.keep ?? 7, keep_pre_upgrade: b.keep_pre_upgrade ?? 3 }), true; } return j({ name: 'dev-20261217-0801.db', bytes: 41200000 }), true; }
  if (/^\/v1\/k3s\/[^/]+\/backups\/[^/]+\/(verify|restore)$/.test(p) && m === 'POST') return j({ file: '/var/lib/fluxvm/k3s-backups/dev/dev-1.db', restorable: true, datastore: 'sqlite', sha256: 'ab12', checks: [{ name: 'checksum', ok: true, detail: 'matches' }] }), true;
  if (p === '/v1/kube/dev' && m === 'GET') return j({ cluster: 'dev', api: 'https://10.0.2.30:6443', vms: [{ name: 'dev-a1', status: 'running' }], metrics: true, truncated: false, nodes: [{ name: 'dev-a1', ready: true, roles: ['control-plane', 'master'], version: 'v1.33.1+k3s1', internal_ip: '10.0.2.30', unschedulable: false, os: 'linux', cpu: '2', memory_mib: 4096, created: iso(86400000), cpu_percent: 12, mem_percent: 41 }], pods: [{ namespace: 'default', name: 'web-7d9c-abcde', containers: ['web'], status: 'Running', phase: 'Running', ready: '1/1', restarts: 0, node: 'dev-a1', pod_ip: '10.42.0.9', created: iso(3600000) }] }), true;
  if (/^\/v1\/kube\/dev\/(nodes|pods|workloads)\//.test(p) && m === 'POST') return j({ ok: true }), true;
  if (/^\/v1\/kube\/dev\/pods\/[^/]+\/[^/]+\/log$/.test(p)) { res.writeHead(200, { 'content-type': 'text/plain' }); res.end('2026-12-17T08:00:01Z listening on :80\n2026-12-17T08:00:07Z GET / 200\n'); return true; }
  // ---- mac ----
  if (p === '/v1/mac/disk') return j({ schema: 1, disk: { free_bytes: 212 * GiB, total_bytes: 1000 * GiB }, images_bytes: 38 * GiB, instances: { count: 2, bytes: 54 * GiB, stopped: [{ name: 'mac-old-3', bytes: 21 * GiB }] }, volumes: [{ name: 'xcode-cache', bytes: 12 * GiB, used_by: ['mac-runner-1'] }, { name: 'scratch', bytes: 3 * GiB, used_by: [] }], prune_preview: { would_free_bytes: 21 * GiB, with_volumes_would_free_bytes: 24 * GiB, note: 'stopped instances (and unused volumes with --volumes); upper bound: APFS clones share blocks' }, fluxctl: { df: 'fluxctl mac system df', prune_preview: 'fluxctl mac system prune --all --volumes --dry-run', prune: 'fluxctl mac system prune --all' } }), true;
  if (/^\/v1\/mac\/schedules\/[^/]+\/(run-now|enable|disable)$/.test(p) && m === 'POST') return j({ ok: true }), true;
  // ---- docker and oci ----
  if (/^\/v1\/docker\/containers\/[^/]+\/logs$/.test(p)) { res.writeHead(200, { 'content-type': 'text/plain' }); res.end('2026-12-17T08:00:01Z started\n2026-12-17T08:00:02Z ready\n'); return true; }
  if (/^\/v1\/oci\/images\/[^/]+\/sbom$/.test(p)) return j({ spdxVersion: 'SPDX-2.3', name: 'alpine:3.22', packages: [] }), true;
  return false;
}

const opView = (o) => {
  o.polls += 1;
  if (o.state === 'running' && o.polls > 2) { o.state = 'done'; o.lines.push('finished'); }
  return { id: o.id, cluster: o.cluster, kind: o.kind, state: o.state, command: o.command, lines: o.lines, error: o.error, explain: o.explain, started_secs_ago: Math.round((Date.now() - o.t0) / 1000) };
};
