// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { splitCount, alertsTile, backupsTile, diskTile, machinesTile, memoryTile } from './tiles';

const counts = (o: Partial<{ running: number; stopped: number; paused: number; failed: number; other: number; total: number }>) => ({ running: 0, stopped: 0, paused: 0, failed: 0, other: 0, total: 0, ...o });

describe('machinesTile', () => {
  it('is idle with no machines and points at creating one', () => {
    const t = machinesTile(counts({}));
    expect([t.tone, t.value, t.sub]).toEqual(['idle', '0', 'None yet. Create one.']);
  });
  it('goes red for a failed machine and yellow for a paused one, and says what else is not running', () => {
    expect(machinesTile(counts({ running: 2, failed: 1, total: 3 })).tone).toBe('bad');
    const p = machinesTile(counts({ running: 1, paused: 1, stopped: 2, total: 4 }));
    expect(p.tone).toBe('warn');
    expect(p.sub).toBe('running · 2 stopped, 1 paused');
    expect(machinesTile(counts({ running: 3, total: 3 })).sub).toBe('all running');
  });
});

describe('memory and disk tiles', () => {
  const g = (value: number | null) => ({ value, sub: 'x of y', empty: '' });
  it('turn yellow at 80 % and red at 92 %', () => {
    expect(memoryTile(g(60)).tone).toBe('ok');
    expect(memoryTile(g(80)).tone).toBe('warn');
    expect(diskTile(g(92)).tone).toBe('bad');
    expect(diskTile(g(41.6)).value).toBe('42%');
  });
  it('say so, not 0 %, when the host reports nothing', () => {
    const t = memoryTile(g(null));
    expect([t.value, t.tone]).toEqual(['—', 'idle']);
  });
});

describe('backupsTile', () => {
  it('warns when the daemon says never, is ok with a real time, idle with no data', () => {
    expect(backupsTile([{ last_backup: 'never' }]).tone).toBe('warn');
    expect(backupsTile([{ last_backup: 'never' }]).sub).toBe('No machine has a disk backup yet');
    expect(backupsTile([{ last_backup: 'never' }, { last_backup: 'never' }]).sub).toBe('2 of 2 hosts have no machine backup');
    expect(backupsTile([{ last_backup: '2 hours ago' }])).toMatchObject({ tone: 'ok', sub: 'Last backup 2 hours ago' });
    expect(backupsTile([]).tone).toBe('idle');
    expect(backupsTile([{ last_backup: '3 days ago' }, { last_backup: 'never' }]).sub).toBe('1 of 2 hosts have no machine backup');
  });
});

describe('alertsTile', () => {
  it('counts errors and warnings and is red on any error', () => {
    expect(alertsTile({ errors: 1, warnings: 2 })).toMatchObject({ value: '3', tone: 'bad' });
    expect(alertsTile({ errors: 0, warnings: 1 }).tone).toBe('warn');
    expect(alertsTile({ errors: 0, warnings: 0 })).toMatchObject({ value: '0', tone: 'ok', sub: 'Nothing needs attention' });
    expect(alertsTile(null).tone).toBe('idle');
  });
});

describe('splitCount', () => {
  it('splits whole numbers and percentages, leaves words alone', () => {
    expect(splitCount('37%')).toEqual({ n: 37, rest: '%' });
    expect(splitCount('3')).toEqual({ n: 3, rest: '' });
    expect(splitCount('OK')).toBeNull();
    expect(splitCount('—')).toBeNull();
    expect(splitCount('None')).toBeNull();
  });
});
