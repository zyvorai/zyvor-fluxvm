// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { initial, type Telemetry } from '@fluxvm/ui-core';
import { vmLive } from './vmMetrics';

const vm = { id: 'a', status: 'running', request: { vcpus: 2 } };
const base = (o: Partial<Telemetry>): Telemetry => ({ ...initial(0), state: 'ok', ...o });

describe('vmLive', () => {
  it('a stopped machine has no numbers and says why', () => {
    expect(vmLive({ ...vm, status: 'stopped' }, base({}))).toMatchObject({ state: 'stopped', cpu: { pct: null } });
  });
  it('no /v1/stats on the daemon is its own state', () => {
    expect(vmLive(vm, base({ state: 'unavailable' })).why).toMatch(/does not serve \/v1\/stats/);
  });
  it('a backend without counters is called out', () => {
    const t = base({ last: { host: {}, vms: [{ id: 'a', backend: 'vz', source: 'none' }] } });
    expect(vmLive(vm, t)).toMatchObject({ state: 'unsupported' });
  });
  it('waits for two samples, then gives CPU as a share of the vCPUs', () => {
    expect(vmLive(vm, base({ last: { host: {}, vms: [{ id: 'a', cpu_seconds_total: 1 }] } })).state).toBe('collecting');
    const p = (v: number, t: number) => ({ t, v });
    const t = base({ last: { host: {}, vms: [{ id: 'a', cpu_seconds_total: 1 }] }, vms: { a: { cores: [p(0.5, 1), p(1, 2)], mem: [p(100, 1), p(200, 2)], net: [p(10, 2)], disk: [] } } });
    const r = vmLive(vm, t);
    expect(r.state).toBe('ok');
    expect(r.cpu.pct).toBe(50);
    expect(r.mem.bytes).toBe(200);
    expect(r.net.bps).toBe(10);
    expect(r.disk.bps).toBeNull();
  });
});
