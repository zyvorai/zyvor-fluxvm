// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @ts-nocheck (reads Rust source with node:fs; the UI tsconfig has no node types)

// Guards the self-test manifest against the daemon, not the mock: for every probe in PROBES, the route's handler is found in the
// router code and each field the probe expects (`shape.list` and `shape.keys`) must be written by that handler's Rust source:
// a `"field":` key in the handler's `json!` body, or a field of the serde response struct named below.
// Limits: this is a text check, not a type check. It does not follow `json!` values built in other functions, flattened or
// renamed serde fields, or the type of a field; it proves the field NAME exists in the source the daemon serializes. A probe
// without an entry here fails, so adding a probe forces the author to point at the Rust code behind it.
import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { PROBES } from './lib/studioTest';
import { SRC, extractRoutes, refMatches } from '../../dev/routes.mjs';

const CRATES = path.join(SRC, '../..');
/** probe id -> the route's handler, and the response struct (file under crates/, name) when the handler returns one. */
const SOURCES: Record<string, { handler: string; struct?: [string, string] }> = {
  vms: { handler: 'list_vms' },
  'vm-disks': { handler: 'list_vm_disks' },
  'vm-snapshots': { handler: 'list_vm_snapshots' },
  stats: { handler: 'node_stats', struct: ['fluxvm-scheduler/src/node_stats.rs', 'NodeStats'] },
  history: { handler: 'host_history' },
  memory: { handler: 'host_memory', struct: ['fluxvm-core/src/pressure_admission.rs', 'HostPressure'] },
  pressure: { handler: 'host_pressure', struct: ['fluxvm-core/src/model.rs', 'VmPressure'] },
  health: { handler: 'cluster_health', struct: ['fluxvm-core/src/health.rs', 'ClusterHealth'] },
  environment: { handler: 'get_environment', struct: ['fluxvm-api/src/environment_api.rs', 'EnvironmentResponse'] },
  'host-details': { handler: 'get_host_details', struct: ['fluxvm-core/src/host_details.rs', 'HostDetails'] },
  'setup-status': { handler: 'get_setup_status', struct: ['fluxvm-api/src/setup_api.rs', 'SetupStatus'] },
  events: { handler: 'list_events' },
  alerts: { handler: 'list', struct: ['fluxvm-scheduler/src/alerts.rs', 'Report'] },
  egress: { handler: 'get_qemu_egress_defaults' },
  netobs: { handler: 'summary' },
  vnets: { handler: 'list_vnets' },
  groups: { handler: 'list_network_groups' },
  services: { handler: 'list_network_services' },
  'host-storage': { handler: 'host_storage', struct: ['fluxvm-scheduler/src/storage_report.rs', 'StorageReport'] },
  'netobs-flows': { handler: 'flows' },
  'netobs-history': { handler: 'history' },
  'netobs-capture': { handler: 'capture_status' },
  'k3s-ops': { handler: 'list_ops' },
  'mac-disk': { handler: 'disk' },
  catalog: { handler: 'list_catalog' },
  instancetypes: { handler: 'list_types' },
  preferences: { handler: 'list_prefs' },
  'stack-templates': { handler: 'list' },
  usage: { handler: 'usage_report', struct: ['fluxvm-core/src/usage.rs', 'Report'] },
  'vm-operations': { handler: 'list_vm_operations' },
  'vm-templates': { handler: 'list_vm_templates' },
  'sandbox-templates': { handler: 'list_templates' },
  pools: { handler: 'list_pools' },
  volumes: { handler: 'list' },
  branches: { handler: 'list_branches' },
  backups: { handler: 'list_backups' },
  sandboxes: { handler: 'list_sandboxes' },
  sessions: { handler: 'list_sessions' },
  'sandbox-runtimes': { handler: 'sandbox_runtimes' },
  'sandbox-density': { handler: 'sandbox_density', struct: ['fluxvm-core/src/agent_density.rs', 'DensityReport'] },
  audit: { handler: 'list', struct: ['fluxvm-scheduler/src/audit.rs', 'Page'] },
};
/** Handlers whose body only calls a helper that builds the JSON: the helper's fn (file under crates/, name) is read instead. */
const HELPERS: Record<string, [string, string]> = { 'sandbox-runtimes': ['fluxvm-scheduler/src/container_sandbox.rs', 'runtime_report'], 'stack-templates': ['fluxvm-core/src/stack_templates.rs', 'gallery_json'], 'mac-disk': ['fluxvm-api/src/mac_disk_api.rs', 'report'], 'netobs-flows': ['fluxvm-api/src/netobs_api.rs', 'flows'], 'netobs-history': ['fluxvm-api/src/netobs_api.rs', 'history'], 'netobs-capture': ['fluxvm-api/src/netobs_api.rs', 'capture_status'] };

/** The text between the braces that open the item `head` (a regex source), balanced. */
function block(src: string, head: string): string | null {
  const m = new RegExp(head).exec(src);
  if (!m) return null;
  const open = src.indexOf('{', m.index + m[0].length - 1);
  let depth = 0;
  for (let i = open; i < src.length; i++) {
    if (src[i] === '{') depth++;
    else if (src[i] === '}' && --depth === 0) return src.slice(open + 1, i);
  }
  return null;
}
const read = (f: string) => fs.readFileSync(path.join(CRATES, f), 'utf8');

describe('probe shapes match the Rust handlers', () => {
  const routes = extractRoutes().node;
  it('every probe has a source entry (and none is stale)', () => {
    expect(PROBES.map((p) => p.id).sort()).toEqual(Object.keys(SOURCES).sort());
  });
  for (const p of PROBES) {
    it(`${p.id}: ${p.path}`, () => {
      const src = SOURCES[p.id];
      const want = p.path.split('?')[0].replace('{vm}', '{}');
      const route = routes.find((r: { method: string; path: string }) => r.method === 'GET' && refMatches({ method: 'GET', path: want }, r));
      expect(route, `no GET route for ${p.path}`).toBeTruthy();
      expect(route.handler, `${p.path} is served by a different handler now: update SOURCES`).toBe(src.handler);
      const fields = [...(p.shape.list ? [p.shape.list] : []), ...Object.keys(p.shape.keys ?? {})];
      if (!fields.length) return; // nothing declared beyond "is an object"
      let text: string;
      let isStruct = false;
      if (src.struct) {
        text = block(read(src.struct[0]), `struct ${src.struct[1]}\\b[^{]*\\{`) ?? '';
        isStruct = true;
      } else {
        const [file, fn] = HELPERS[p.id] ?? [`fluxvm-api/src/${route.file}`, src.handler];
        text = block(read(file), `fn ${fn}\\b[^{]*\\{`) ?? '';
      }
      expect(text, `could not read the Rust source behind ${p.id}`).not.toBe('');
      for (const f of fields) {
        const found = isStruct ? new RegExp(`^\\s*(?:pub\\s+)?${f}\\s*:`, 'm').test(text) : new RegExp(`"${f}"\\s*:`).test(text);
        expect(found, `probe ${p.id} expects \`${f}\` but the daemon's ${isStruct ? `struct ${src.struct![1]}` : `handler ${src.handler}`} does not write it`).toBe(true);
      }
    });
  }
  it('catches the three original mistakes', () => {
    const body = (id: string) => { const s = SOURCES[id]; return block(read(s.struct![0]), `struct ${s.struct![1]}\\b[^{]*\\{`) ?? ''; };
    expect(/^\s*(?:pub\s+)?total_mib\s*:/m.test(body('memory'))).toBe(false);
    expect(/^\s*(?:pub\s+)?cpu\s*:/m.test(body('pressure'))).toBe(false);
  });
});
