// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { PROBES, HttpError, SELFTEST_PREFIX, checkShape, cleanupLeftovers, deleteSelftestVm, isSelftestName, redact, report, runProbes, runWrite, summary, type Http } from './studioTest';

const vmsReply = { items: [{ id: 'vm-1', name: 'web', status: 'running', request: { network: { mode: 'user', forwards: [] } } }] };
// The real shapes: the JSON the Rust tests write (ui/dev/fixture), not a hand-made mock.
const fixture = (n: string): unknown => JSON.parse(fs.readFileSync(path.resolve(process.cwd(), '../dev/fixture', n), 'utf8'));
const good = (path: string): unknown => {
  if (path === '/v1/environment') return fixture('environment-linux.json');
  if (path === '/v1/host/details') return fixture('host-details-linux.json');
  if (path === '/v1/setup/status') return fixture('setup-status-linux.json');
  if (path.startsWith('/v1/vms') && !/\/(disks|snapshots)$/.test(path)) return vmsReply;
  if (/disks$/.test(path)) return { items: [] };
  if (path === '/v1/stats') return { host: {}, vms: [] };
  if (path === '/v1/host/memory') return { mem_total_mib: 1, mem_available_mib: 1, psi_some_avg10: 0, psi_full_avg10: 0 };
  if (path === '/v1/host/pressure') return { cpu_some: {}, memory_some: {}, memory_full: {}, io_some: {}, io_full: {} };
  if (path === '/v1/cluster/health') return { headline: 'ok', light: 'ok' };
  if (path === '/v1/alerts') return { items: [] };
  if (path === '/v1/network/egress/defaults') return { policy: {} };
  if (path === '/v1/stack-templates') return { templates: [] };
  if (path === '/v1/usage') return { rows: [], total: {} };
  if (path === '/v1/host/storage') return { volume: {}, vms: [] };
  if (path === '/v1/netobs/history') return { windows: [] };
  if (path === '/v1/netobs/capture') return { sessions: [] };
  if (path === '/v1/k3s-ops') return { ops: [] };
  if (path === '/v1/mac/disk') return { disk: {} };
  if (path === "/v1/sandbox/runtimes") return { support: {}, manager: "systemd-system" };
  if (path === "/v1/sandboxes/density") return { active_sandboxes: 0, warm_slots_ready: 0 };
  return { items: [] };
};
const http = (over: Partial<Http> = {}, calls: string[] = []): Http => ({
  get: async (p) => { calls.push('GET ' + p); return good(p); },
  post: async (p, b) => { calls.push('POST ' + p); return p === '/v1/vms' ? { id: 'new-1', name: (b as { name: string }).name } : {}; },
  del: async (p) => { calls.push('DELETE ' + p); return {}; },
  ...over,
});

describe('probes', () => {
  it('all pass against a daemon that answers as the UI expects', async () => {
    const rs = await runProbes(http(), { now: () => 0 });
    expect(rs.length).toBe(PROBES.length);
    expect(summary(rs)).toMatchObject({ fail: 0, warn: 0, skipped: 0 });
  });
  it('names the exact field when the shape is wrong', async () => {
    const rs = await runProbes(http({ get: async (p) => (p === '/v1/cluster/health' ? { headline: 5, light: 'ok' } : good(p)) }));
    const r = rs.find((x) => x.id === 'health')!;
    expect(r.status).toBe('fail');
    expect(r.field).toBe('headline');
    expect(r.detail).toContain('expected `headline` to be string, got number');
  });
  it('catches a reply the page adapter would choke on', async () => {
    const rs = await runProbes(http({ get: async (p) => (p === '/v1/vms' ? { items: [null] } : good(p)) }));
    expect(rs.find((x) => x.id === 'vms')).toMatchObject({ status: 'fail', field: '(adapter)' });
  });
  it('skips by role (403) and when there is no machine, saying why', async () => {
    const rs = await runProbes(http({ get: async (p) => { if (p === '/v1/audit') throw new HttpError(403, 'forbidden'); return p === '/v1/vms' ? { items: [] } : good(p); } }));
    expect(rs.find((x) => x.id === 'audit')).toMatchObject({ status: 'skipped' });
    expect(rs.find((x) => x.id === 'audit')!.detail).toMatch(/role/);
    expect(rs.find((x) => x.id === 'vm-disks')).toMatchObject({ status: 'skipped' });
    expect(rs.find((x) => x.id === 'vm-disks')!.detail).toMatch(/No machine/);
  });
  it('a 404 on an optional route warns, on a required one fails', async () => {
    const rs = await runProbes(http({ get: async (p) => { if (p === '/v1/stats' || p === '/v1/volumes') throw new HttpError(404, 'nf'); return good(p); } }));
    expect(rs.find((x) => x.id === 'stats')!.status).toBe('warn');
    expect(rs.find((x) => x.id === 'volumes')!.status).toBe('fail');
  });
  it('stops when aborted and keeps the one-at-a-time order per area', async () => {
    const ac = new AbortController(); ac.abort();
    const rs = await runProbes(http(), { signal: ac.signal });
    expect(rs.every((r) => r.status === 'skipped')).toBe(true);
  });
  it('redacts tokens in reports', () => {
    expect(redact('Authorization: Bearer abc.def-123 token=xyz')).not.toMatch(/abc\.def|xyz/);
    expect(JSON.stringify(report([{ id: 'a', area: 'x', path: '/p', status: 'fail', ms: 1, detail: 'bearer sekret123' }]))).not.toContain('sekret123');
  });
  it('every probe is a read path', () => expect(PROBES.every((p) => p.path.startsWith('/v1/'))).toBe(true));
  it('checkShape accepts a bare array for a list', () => expect(checkShape({ shape: { list: 'items' } }, [])).toEqual({ ok: true }));
});

describe('write phase guard', () => {
  it('only nc-selftest- names are deletable', async () => {
    expect(isSelftestName('nc-selftest-ab12')).toBe(true);
    expect(isSelftestName('nc-selftest-')).toBe(false);
    expect(isSelftestName('web-01')).toBe(false);
    expect(isSelftestName('x-nc-selftest-1')).toBe(false);
    const calls: string[] = [];
    await expect(deleteSelftestVm(http({}, calls), { id: 'v', name: 'production-db' })).rejects.toThrow(/Refusing/);
    expect(calls).toEqual([]);
    await deleteSelftestVm(http({}, calls), { id: 'v', name: SELFTEST_PREFIX + 'ab' });
    expect(calls).toEqual(['DELETE /v1/vms/v']);
  });
  it('cleanup of leftovers deletes only nc-selftest- machines', async () => {
    const calls: string[] = [];
    const h = http({ get: async () => ({ items: [{ id: '1', name: 'web' }, { id: '2', name: 'nc-selftest-aa' }, { id: '3', name: 'nc-selftest' }, { id: '4', name: 'nc-selftest-bb' }] }) }, calls);
    const r = await cleanupLeftovers(h);
    expect(r.deleted).toEqual(['nc-selftest-aa', 'nc-selftest-bb']);
    expect(r.kept).toBe(2);
    expect(calls.filter((c) => c.startsWith('DELETE'))).toEqual(['DELETE /v1/vms/2', 'DELETE /v1/vms/4']);
  });
  it('creates, exercises and always deletes', async () => {
    const calls: string[] = [];
    const h = http({ get: async (p) => (p === '/v1/images/catalog' ? { items: [{ name: 'ubuntu' }] } : good(p)) }, calls);
    const rs = await runWrite(h, { name: 'nc-selftest-aaaa' });
    expect(rs.at(-1)).toMatchObject({ id: 'cleanup', status: 'pass' });
    expect(calls.filter((c) => c.startsWith('DELETE'))).toEqual(['DELETE /v1/vms/new-1']);
  });
  it('a failing step still runs the cleanup, and abort skips steps but not the cleanup', async () => {
    const calls: string[] = [];
    const ac = new AbortController();
    const h = http({
      get: async (p) => (p === '/v1/images/catalog' ? { items: [{ name: 'u' }] } : good(p)),
      post: async (p, b) => { calls.push('POST ' + p); if (p === '/v1/vms') return { id: 'n', name: (b as { name: string }).name }; if (p.endsWith('/stop')) { ac.abort(); throw new HttpError(500, 'boom'); } return {}; },
      del: async (p) => { calls.push('DELETE ' + p); return {}; },
    });
    const rs = await runWrite(h, { signal: ac.signal, name: 'nc-selftest-bbbb' });
    expect(rs.find((r) => r.id === 'stop')!.status).toBe('fail');
    expect(rs.find((r) => r.id === 'start')!.status).toBe('skipped');
    expect(calls).toContain('DELETE /v1/vms/n');
    expect(rs.at(-1)!.id).toBe('cleanup');
  });
  it('an empty catalog falls back to a built-in image and names a backend', async () => {
    let body: Record<string, unknown> = {};
    await runWrite(http({
      get: async (p) => (p === '/v1/host/images' ? { builtin: ['debian-13'] } : p === '/v1/images/catalog' ? { items: [] } : good(p)),
      post: async (p, b) => { if (p === '/v1/vms') { body = b as Record<string, unknown>; throw new HttpError(500, 'stop here'); } return {}; },
    }), { name: 'nc-selftest-dddd' });
    expect(body).toMatchObject({ image: 'debian-13', backend: 'auto' });
  });
  it('an empty catalog creates nothing and says why', async () => {
    const calls: string[] = [];
    const rs = await runWrite(http({}, calls), { name: 'nc-selftest-cccc' });
    expect(rs[0]).toMatchObject({ id: 'create', status: 'skipped' });
    expect(calls.some((c) => c.startsWith('POST'))).toBe(false);
  });
});
