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
    expect(flowModel(vms, { mode: 'loopback', rules: [] }, null)).toMatchObject({ edge: 'blocked', edgeLabel: 'Nothing leaves' });
    expect(flowModel(vms, { mode: 'allowlist', rules: [{}, {}] }, null)).toMatchObject({ edge: 'filtered', edgeLabel: '2 allowed destinations' });
    expect(flowModel(vms, { mode: 'audit', rules: [] }, null).edge).toBe('recorded');
    expect(flowModel(vms, { mode: 'open', rules: [] }, null).edge).toBe('open');
  });
  it('is honest when the policy or the counters are not reported', () => {
    const m = flowModel(vms, null, null);
    expect(m).toMatchObject({ edge: 'unknown', policy: { mode: null, label: 'Not reported' }, counters: { flows: null, drops: null } });
    expect(flowModel(vms, { mode: 'open' }, { flows: 10, drops: 2, dns_queries: 5, bytes: 100 }).counters).toEqual({ flows: 10, drops: 2, dns: 5, bytes: 100 });
  });
});
