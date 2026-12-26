// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { flowModel } from './flow';

const vms = [
  { status: 'running', backend: 'qemu', request: { network: { mode: 'user' } } },
  { status: 'running', backend: 'qemu', request: { network: { mode: 'tap' } } },
  { status: 'stopped', backend: 'qemu', request: { network: { mode: 'user' } } },
];

describe('flowModel', () => {
  it('counts what is running by how it is connected', () => {
    expect(flowModel(vms, { mode: 'loopback', rules: [] }, null).machines).toEqual({ running: 2, total: 3, userMode: 1, bridged: 1 });
  });
  it('turns the policy mode into how the edge to the internet is drawn', () => {
    const none = { available: true, machines: {} };
    const edge = (mode: string, rules: unknown[] = []) => flowModel([], { mode, rules }, null, none);
    expect(edge('loopback')).toMatchObject({ edge: 'blocked', edgeLabel: 'Nothing leaves' });
    expect(edge('allowlist', [{}, {}])).toMatchObject({ edge: 'filtered', edgeLabel: '2 allowed destinations' });
    expect(edge('audit').edge).toBe('recorded');
    expect(edge('open').edge).toBe('open');
  });
  it('draws what is enforced on the running machines', () => {
    const loopback = { mode: 'loopback', rules: [] };
    const edge = (machines: Record<string, number>, available = true) => flowModel(vms, available ? loopback : null, null, { available, machines, detail: 'no filter here' });
    expect(edge({ isolated: 2 }).edge).toBe('blocked');
    expect(edge({ isolated: 2 }, false).edge).toBe('blocked');
    expect(edge({ isolated: 1, open: 1 })).toMatchObject({ edge: 'open', edgeLabel: '1 of 2 unrestricted' });
    expect(edge({ isolated: 1, unknown: 1 }).edge).toBe('unknown');
    expect(edge({ isolated: 1, allowlist: 1 }).edge).toBe('filtered');
    expect(edge({}, false)).toMatchObject({ edge: 'unknown', edgeLabel: 'Not enforced on this host', policy: { label: 'Not enforced' } });
    expect(flowModel(vms, loopback, null).edge).toBe('unknown');
  });
  it('is honest when the policy or the counters are not reported', () => {
    const m = flowModel(vms, null, null);
    expect(m).toMatchObject({ edge: 'unknown', policy: { mode: null, label: 'Not reported' }, counters: { flows: null, drops: null } });
    expect(flowModel(vms, { mode: 'open' }, { flows: 10, drops: 2, dns_queries: 5, bytes: 100 }).counters).toEqual({ flows: 10, drops: 2, dns: 5, bytes: 100 });
  });
});
