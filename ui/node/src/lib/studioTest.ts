// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The Studio self-test engine: read-only probes of the daemon routes Studio uses, each checked for status, JSON shape (the
// fields the UI reads), latency and "the page's own adapter can digest it", plus an opt-in write phase that only ever creates and
// deletes machines named `nc-selftest-*`. Pure and injectable (no React, no fetch of its own) so it is unit-tested.
import { describeNetwork } from './vmNet';
import { fleetCounts } from './dash';

export const SELFTEST_PREFIX = 'nc-selftest-';
export type Status = 'pass' | 'warn' | 'fail' | 'skipped';
export type Kind = 'array' | 'object';

export interface Probe {
  id: string;
  area: string;
  /** GET path; `{vm}` is replaced by the id of the first machine, and the probe is skipped when there is none. */
  path: string;
  /** Where the list lives: the reply itself ('array') or `items` ('items'), or an object whose `keys` must exist. */
  shape: { list?: string; keys?: Record<string, 'string' | 'number' | 'boolean' | 'object' | 'array' | 'number?' | 'object?'> };
  // A `?` type also accepts null: the daemon sends `Option` fields as null where the host cannot report them (no PSI on macOS).
  /** Older daemons lack the route: a 404 is a warning, not a failure. */
  optional?: boolean;
  needsVm?: boolean;
  /** Runs the same pure adapter the page uses; it throws when the reply would break the page. */
  adapter?: (data: unknown) => void;
}

const list = (list = 'items') => ({ list });
const adaptVms = (d: unknown) => {
  const items = (d as { items: { status: string }[] }).items;
  fleetCounts(items);
  for (const v of items) describeNetwork(v as never);
};

/** The one manifest: the coverage test checks every path here is a real GET route that Studio calls. */
export const PROBES: Probe[] = [
  { id: 'vms', area: 'Machines', path: '/v1/vms', shape: list(), adapter: adaptVms },
  { id: 'vm-disks', area: 'Machines', path: '/v1/vms/{vm}/disks', shape: list(), needsVm: true },
  { id: 'vm-snapshots', area: 'Machines', path: '/v1/vms/{vm}/snapshots', shape: list(), needsVm: true },
  { id: 'vm-operations', area: 'Machines', path: '/v1/vms/{vm}/operations', shape: list(), needsVm: true },
  { id: 'stats', area: 'Host', path: '/v1/stats', shape: { keys: { host: 'object', vms: 'array' } }, optional: true },
  { id: 'history', area: 'Host', path: '/v1/host/history', shape: list(), optional: true },
  { id: 'memory', area: 'Host', path: '/v1/host/memory', shape: { keys: { mem_total_mib: 'number?' } }, optional: true },
  { id: 'pressure', area: 'Host', path: '/v1/host/pressure', shape: { keys: { cpu_some: 'object?' } }, optional: true },
  { id: 'health', area: 'Home', path: '/v1/cluster/health', shape: { keys: { headline: 'string', light: 'string' } } },
  { id: 'environment', area: 'Home', path: '/v1/environment', shape: { keys: { schema: 'number', platform: 'string', kubernetes: 'array', runtimes: 'array', summary: 'array' } }, optional: true },
  { id: 'host-details', area: 'Host', path: '/v1/host/details', shape: { keys: { schema: 'number', platform: 'string', readiness: 'object', memory: 'object', cpu: 'object', storage: 'object' } }, optional: true },
  { id: 'setup-status', area: 'Home', path: '/v1/setup/status', shape: { keys: { schema: 'number', platform: 'string', service_manager: 'string', version: 'string', listen: 'string', listen_loopback: 'boolean', tls: 'object', auth: 'object' } }, optional: true },
  { id: 'events', area: 'Home', path: '/v1/events?source=all&limit=12', shape: list() },
  { id: 'alerts', area: 'Home', path: '/v1/alerts', shape: { keys: { items: 'array' } } },
  { id: 'egress', area: 'Network', path: '/v1/network/egress/defaults', shape: { keys: { policy: 'object?' } } },
  { id: 'netobs', area: 'Network', path: '/v1/netobs/summary', shape: { keys: {} }, optional: true },
  { id: 'vnets', area: 'Network', path: '/v1/network/vnets', shape: list(), optional: true },
  { id: 'groups', area: 'Network', path: '/v1/network/groups', shape: list(), optional: true },
  { id: 'services', area: 'Network', path: '/v1/network/services', shape: list(), optional: true },
  { id: 'host-storage', area: 'Host', path: '/v1/host/storage', shape: { keys: { volume: 'object', vms: 'array' } }, optional: true },
  { id: 'netobs-flows', area: 'Network', path: '/v1/netobs/flows?limit=5', shape: list(), optional: true },
  { id: 'netobs-history', area: 'Network', path: '/v1/netobs/history', shape: { keys: { windows: 'array' } }, optional: true },
  { id: 'netobs-capture', area: 'Network', path: '/v1/netobs/capture', shape: { keys: { sessions: 'array' } }, optional: true },
  { id: 'k3s-ops', area: 'Platform', path: '/v1/k3s-ops', shape: { keys: { ops: 'array' } }, optional: true },
  { id: 'mac-disk', area: 'Platform', path: '/v1/mac/disk', shape: { keys: { disk: 'object' } }, optional: true },
  { id: 'catalog', area: 'Images', path: '/v1/images/catalog', shape: list() },
  { id: 'instancetypes', area: 'Images', path: '/v1/instancetypes', shape: list(), optional: true },
  { id: 'preferences', area: 'Images', path: '/v1/preferences', shape: list(), optional: true },
  { id: 'stack-templates', area: 'Images', path: '/v1/stack-templates', shape: { keys: { templates: 'array' } }, optional: true },
  { id: 'usage', area: 'Govern', path: '/v1/usage', shape: { keys: { rows: 'array', total: 'object' } }, optional: true },
  { id: 'vm-templates', area: 'Images', path: '/v1/vm-templates', shape: list() },
  { id: 'sandbox-templates', area: 'Images', path: '/v1/templates', shape: list() },
  { id: 'pools', area: 'Images', path: '/v1/pools', shape: list() },
  { id: 'volumes', area: 'Storage', path: '/v1/volumes', shape: list() },
  { id: 'branches', area: 'Storage', path: '/v1/branches', shape: list() },
  { id: 'backups', area: 'Storage', path: '/v1/backups', shape: list() },
  { id: 'sandboxes', area: 'Agents', path: '/v1/sandboxes', shape: list() },
  { id: 'sessions', area: 'Agents', path: '/v1/agents/sessions', shape: list() },
  { id: 'sandbox-runtimes', area: 'Agents', path: '/v1/sandbox/runtimes', shape: { keys: { support: 'object', manager: 'string' } }, optional: true },
  { id: 'sandbox-density', area: 'Agents', path: '/v1/sandboxes/density', shape: { keys: { active_sandboxes: 'number', warm_slots_ready: 'number' } }, optional: true },
  { id: 'audit', area: 'Govern', path: '/v1/audit', shape: list(), optional: true },
];

export interface Result { id: string; area: string; path: string; status: Status; ms: number | null; detail: string; field?: string }

export interface Http {
  get(path: string): Promise<unknown>;
  post(path: string, body?: unknown): Promise<unknown>;
  del(path: string): Promise<unknown>;
}
export class HttpError extends Error { constructor(public status: number, message: string) { super(message); } }

const typeOf = (v: unknown): string => (Array.isArray(v) ? 'array' : v === null ? 'null' : typeof v);

/** Pure shape check: names the exact field that is wrong. */
export function checkShape(p: Pick<Probe, 'shape'>, data: unknown): { ok: true } | { ok: false; field: string; detail: string } {
  const { list: key, keys } = p.shape;
  if (key) {
    const arr = Array.isArray(data) ? data : data && typeof data === 'object' ? (data as Record<string, unknown>)[key] : undefined;
    if (!Array.isArray(arr)) return { ok: false, field: key, detail: `expected \`${key}\` to be an array, got ${typeOf(data && typeof data === 'object' ? (data as Record<string, unknown>)[key] : data)}` };
  }
  if (keys) {
    if (!data || typeof data !== 'object' || Array.isArray(data)) return { ok: false, field: '(root)', detail: `expected an object, got ${typeOf(data)}` };
    for (const [k, t] of Object.entries(keys)) {
      const v = (data as Record<string, unknown>)[k];
      if (typeOf(v) !== t.replace('?', '') && !(t.endsWith('?') && v === null)) return { ok: false, field: k, detail: `expected \`${k}\` to be ${t}, got ${typeOf(v)}` };
    }
  }
  return { ok: true };
}

export const redact = (s: string): string =>
  s.replace(/(bearer\s+)[\w.\-~+/=]+/gi, '$1[redacted]').replace(/("?(?:token|secret|password|authorization|cookie)"?\s*[:=]\s*)"?[^"\s,}]+"?/gi, '$1[redacted]');

export interface RunOpts { concurrency?: number; signal?: AbortSignal; now?: () => number; onResult?: (r: Result) => void }

/** Runs the probes: areas in parallel up to `concurrency` (default 2), each area strictly one probe at a time. */
export async function runProbes(http: Http, opts: RunOpts = {}, probes: Probe[] = PROBES): Promise<Result[]> {
  const now = opts.now ?? (() => performance.now());
  const out: Result[] = [];
  const emit = (r: Result) => { out.push(r); opts.onResult?.(r); };
  let vmId: string | undefined;
  try { const d = (await http.get('/v1/vms')) as { items?: { id?: string }[] }; vmId = d.items?.find((v) => v.id)?.id; } catch { /* the vms probe reports it */ }
  const byArea = new Map<string, Probe[]>();
  for (const p of probes) byArea.set(p.area, [...(byArea.get(p.area) ?? []), p]);
  const queue = [...byArea.values()];
  const worker = async () => {
    for (let a = queue.shift(); a; a = queue.shift()) {
      for (const p of a) {
        const base = { id: p.id, area: p.area };
        if (opts.signal?.aborted) { emit({ ...base, path: p.path, status: 'skipped', ms: null, detail: 'Stopped before this probe ran.' }); continue; }
        if (p.needsVm && !vmId) { emit({ ...base, path: p.path, status: 'skipped', ms: null, detail: 'No machine exists yet, so there is no real id to read. Create one and run again.' }); continue; }
        const path = p.path.replace('{vm}', vmId ?? '');
        const t0 = now();
        try {
          const data = await http.get(path);
          const ms = Math.round(now() - t0);
          const s = checkShape(p, data);
          if (!s.ok) { emit({ ...base, path, status: 'fail', ms, detail: s.detail, field: s.field }); continue; }
          try { p.adapter?.(data); } catch (e) { emit({ ...base, path, status: 'fail', ms, detail: `The page's adapter would break on this reply: ${(e as Error).message}`, field: '(adapter)' }); continue; }
          emit({ ...base, path, status: ms > 2000 ? 'warn' : 'pass', ms, detail: ms > 2000 ? `Slow: ${ms} ms.` : 'OK' });
        } catch (e) {
          const ms = Math.round(now() - t0);
          const st = e instanceof HttpError ? e.status : 0;
          if (st === 403) emit({ ...base, path, status: 'skipped', ms, detail: 'This token\'s role may not read this route (403).' });
          else if (st === 404 && p.optional) emit({ ...base, path, status: 'warn', ms, detail: 'Not on this daemon (404): an older version. Studio shows an explanation instead.' });
          else emit({ ...base, path, status: 'fail', ms, detail: redact(st ? `HTTP ${st}: ${(e as Error).message}` : (e as Error).message) });
        }
      }
    }
  };
  await Promise.all(Array.from({ length: Math.max(1, opts.concurrency ?? 2) }, worker));
  return out;
}

export const summary = (rs: Result[]) => ({
  pass: rs.filter((r) => r.status === 'pass').length, warn: rs.filter((r) => r.status === 'warn').length,
  fail: rs.filter((r) => r.status === 'fail').length, skipped: rs.filter((r) => r.status === 'skipped').length,
});

export function report(rs: Result[], meta: { version?: string; at?: string } = {}) {
  return { kind: 'studio-selftest', schema: 1, at: meta.at ?? new Date().toISOString(), daemon_version: meta.version ?? null, summary: summary(rs), results: rs.map((r) => ({ ...r, detail: redact(r.detail) })) };
}

// ---- write phase: only `nc-selftest-*`, always cleaned up -----------------------------------------------------------------
export const isSelftestName = (n: unknown): n is string => typeof n === 'string' && n.startsWith(SELFTEST_PREFIX) && n.length > SELFTEST_PREFIX.length;
export const selftestName = (rnd: () => number = Math.random): string => SELFTEST_PREFIX + Math.floor(rnd() * 0xffffff).toString(16).padStart(6, '0');

/** The only delete the self-test has: it looks the machine up and refuses anything that is not `nc-selftest-*`. */
export async function deleteSelftestVm(http: Http, vm: { id: string; name: string }): Promise<void> {
  if (!isSelftestName(vm.name)) throw new Error(`Refusing to delete "${vm.name}": the self-test only deletes machines named ${SELFTEST_PREFIX}*`);
  await http.del(`/v1/vms/${vm.id}`);
}

/** Deletes every listed `nc-selftest-*` machine and nothing else; returns what it deleted and what it left alone. */
export async function cleanupLeftovers(http: Http): Promise<{ deleted: string[]; kept: number; errors: string[] }> {
  const d = (await http.get('/v1/vms')) as { items?: { id: string; name: string }[] };
  const items = d.items ?? [];
  const mine = items.filter((v) => isSelftestName(v.name));
  const errors: string[] = [], deleted: string[] = [];
  for (const v of mine) { try { await deleteSelftestVm(http, v); deleted.push(v.name); } catch (e) { errors.push(`${v.name}: ${(e as Error).message}`); } }
  return { deleted, kept: items.length - mine.length, errors };
}

export const WRITE_PLAN = [
  'Create one throwaway machine named nc-selftest-<random> (1 vCPU, 512 MiB) from the first image in the catalog',
  'Stop it, start it again, pause and resume it where the backend allows, and restart it',
  'Take a snapshot where the backend allows',
  'Delete the machine (always, even if a step fails or you press Abort)',
] as const;

export async function runWrite(http: Http, opts: { signal?: AbortSignal; onResult?: (r: Result) => void; name?: string; now?: () => number } = {}): Promise<Result[]> {
  const now = opts.now ?? (() => performance.now());
  const out: Result[] = [];
  const emit = (id: string, path: string, status: Status, ms: number | null, detail: string) => { const r = { id, area: 'Write phase', path, status, ms, detail }; out.push(r); opts.onResult?.(r); };
  let vm: { id: string; name: string } | undefined;
  const name = opts.name ?? selftestName();
  const step = async (id: string, path: string, fn: () => Promise<unknown>, skipIf?: string) => {
    if (opts.signal?.aborted) return emit(id, path, 'skipped', null, 'Aborted; only the cleanup runs.');
    if (skipIf) return emit(id, path, 'skipped', null, skipIf);
    const t0 = now();
    try { await fn(); emit(id, path, 'pass', Math.round(now() - t0), 'OK'); }
    catch (e) { const st = e instanceof HttpError ? e.status : 0; emit(id, path, st === 403 ? 'skipped' : st === 404 || st === 409 || st === 501 ? 'warn' : 'fail', Math.round(now() - t0), st === 403 ? 'Role too low (403).' : redact(st ? `HTTP ${st}: ${(e as Error).message}` : (e as Error).message)); }
  };
  try {
    const cat = (await http.get('/v1/images/catalog').catch(() => ({ items: [] }))) as { items?: { name?: string }[] };
    // A host with an empty catalog still has its built-in images.
    const image = cat.items?.find((i) => i.name)?.name
      ?? ((await http.get('/v1/host/images').catch(() => ({}))) as { builtin?: string[] }).builtin?.[0];
    await step('create', '/v1/vms', async () => { const v = (await http.post('/v1/vms', { name, image, backend: 'auto', vcpus: 1, memory_mib: 512 })) as { id?: string; name?: string }; if (v?.id) vm = { id: v.id, name: v.name ?? name }; }, image ? undefined : 'There is no catalog or built-in image to create a machine from.');
    if (vm) {
      const id = vm.id;
      await step('stop', `/v1/vms/${id}/stop`, () => http.post(`/v1/vms/${id}/stop`, {}));
      await step('start', `/v1/vms/${id}/start`, () => http.post(`/v1/vms/${id}/start`, {}));
      await step('pause', `/v1/vms/${id}/pause`, () => http.post(`/v1/vms/${id}/pause`, {}));
      await step('resume', `/v1/vms/${id}/resume`, () => http.post(`/v1/vms/${id}/resume`, {}));
      await step('restart', `/v1/vms/${id}/restart`, () => http.post(`/v1/vms/${id}/restart`, {}));
      await step('snapshot', `/v1/vms/${id}/snapshot`, () => http.post(`/v1/vms/${id}/snapshot`, { tag: 'nc-selftest' }));
    }
  } finally {
    // Cleanup ignores the abort signal on purpose, and looks the machine up by name so a lost create reply is still cleaned.
    const t0 = now();
    try {
      const target = vm ?? ((await http.get('/v1/vms').catch(() => ({ items: [] }))) as { items?: { id: string; name: string }[] }).items?.find((v) => v.name === name);
      if (target) { await deleteSelftestVm(http, target); emit('cleanup', `/v1/vms/${target.id}`, 'pass', Math.round(now() - t0), `Deleted ${target.name}.`); }
      else emit('cleanup', '/v1/vms', 'pass', null, 'Nothing to clean up.');
    } catch (e) { emit('cleanup', '/v1/vms', 'fail', Math.round(now() - t0), `Could not delete the test machine: ${(e as Error).message}. Use "Clean up leftovers".`); }
  }
  return out;
}
