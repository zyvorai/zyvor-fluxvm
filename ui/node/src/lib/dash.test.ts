// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { capacityGauge, cpuGauge, diskGauge, fleetCounts, memoryGauge, nextAction } from './dash';
import type { ClusterHealth } from './health';

const health = (over: Partial<ClusterHealth> = {}): ClusterHealth => ({
  schema: 1,
  light: 'warn',
  headline: '1 of 1 machine needs attention',
  machines: [{ name: 'host', platform: 'linux', local: true, light: 'warn', headline: '', version: '0.4.35', update: null, capacity: { room_for_vms: 3, macos_in_use: null, macos_limit: null, disk_free_gib: 50, summary: '' }, last_backup: 'never', checks_passed: 9, items: [{ id: 'backup', machine: 'host', source: 'backup', severity: 'warn', message: 'No backup yet', cause: 'Nothing has been backed up, so a disk failure would lose your machines.', fix: { command: 'fluxctl backup create --all', steps: null, safe: false, action: null, needs_sudo: false, needs_restart: false, needs_login: false, changes_security: false }, explain: 'NO_BACKUP' }] }],
  items: [],
  capacity: { room_for_vms: 3, macos_in_use: null, macos_limit: null, disk_free_gib: 50, summary: 'Room for 3 more' },
  next_action: { text: 'Back up your machines', command: null, safe: false, machine: 'host' },
  ...over,
});

describe('fleetCounts', () => {
  it('buckets machine states', () => {
    expect(fleetCounts([{ status: 'running' }, { status: 'running' }, { status: 'stopped' }, { status: 'failed' }, { status: 'paused' }, { status: 'creating' }])).toEqual({ running: 2, stopped: 1, paused: 1, failed: 1, other: 1, total: 6 });
    expect(fleetCounts([]).total).toBe(0);
  });
});

describe('gauges', () => {
  it('memory and disk from the host report, or an honest reason', () => {
    expect(memoryGauge({ memory_total_mib: 16000, memory_available_mib: 4000 }).value).toBe(75);
    expect(memoryGauge(undefined).value).toBeNull();
    expect(memoryGauge(undefined).empty).toMatch(/did not report its memory/);
    expect(diskGauge({ disk_total_bytes: 1000, disk_free_bytes: 250 }).value).toBe(75);
    expect(diskGauge({}).empty).toMatch(/fluxctl doctor/);
  });
  it('CPU explains that it is a rate, and capacity says how many more fit', () => {
    expect(cpuGauge(null, 8, false).empty).toMatch(/two samples/);
    expect(cpuGauge(null, 8, true).empty).toMatch(/second sample/);
    expect(cpuGauge(12, 8, true).sub).toBe('across 8 cores');
    const c = capacityGauge(2, 3);
    expect(c).toMatchObject({ value: 40, room: 3 });
    expect(c.sub).toBe('Room for 3 more machines');
    expect(capacityGauge(1, 1).sub).toBe('Room for 1 more machine');
    expect(capacityGauge(5, 0).sub).toBe('No room for another machine');
    expect(capacityGauge(1, null).value).toBeNull();
  });
});

describe('nextAction', () => {
  it('names how serious it is, why, and the exact command', () => {
    const n = nextAction(health());
    expect(n).toMatchObject({ tone: 'warn', severity: 'Worth doing soon', title: 'Back up your machines', command: 'fluxctl backup create --all', machine: 'host', more: 0 });
    expect(n.why).toMatch(/disk failure/);
  });
  it('is calm when everything is fine', () => {
    const n = nextAction(health({ light: 'ok', machines: [], next_action: { text: 'Nothing to do', command: null, safe: false, machine: null } }));
    expect(n).toMatchObject({ tone: 'ok', severity: 'All clear', command: null });
  });
  it('prefers the server command and counts the rest', () => {
    const h = health({ next_action: { text: 'Fix it', command: 'fluxctl fix', safe: true, machine: 'host' } });
    h.items = [{ id: 'x', machine: 'host', source: 's', severity: 'fail', message: 'Disk is full', cause: null, fix: null, explain: null }];
    const n = nextAction(h);
    expect(n.command).toBe('fluxctl fix');
    expect(n.tone).toBe('bad');
    expect(n.more).toBe(1);
  });
});
