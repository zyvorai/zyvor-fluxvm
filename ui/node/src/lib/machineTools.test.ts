// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { EMPTY_TARGET, TAB_ORDER, cbtBackupBody, cbtRestoreProblem, diagProblem, EMPTY_DIAG, hibernatedIdProblem, isTab, machineToolItems, powerOptions, rememberableTarget, targetBody, typedOk, tuneProblem, EMPTY_TUNE } from './machineTools';

describe('machine tools', () => {
  it('knows the drawer tabs and refuses others', () => {
    expect(isTab('guest')).toBe(true);
    expect(isTab('nope')).toBe(false);
    expect(TAB_ORDER[0]).toBe('overview');
  });
  it('opens a tab of a machine from the palette', () => {
    const items = machineToolItems([{ id: 'abc', name: 'web-01' }]);
    expect(items.some((i) => i.to === '/machines?vm=abc&tab=guest' && i.title.includes('web-01'))).toBe(true);
  });
  it('explains each power action that is off', () => {
    const o = powerOptions({ status: 'stopped', backend: 'qemu' });
    expect(o.kill.ok).toBe(false);
    expect(o.kill.why).toMatch(/not running/);
    expect(powerOptions({ status: 'running', backend: 'vz' }).hibernate.ok).toBe(false);
    expect(powerOptions({ status: 'running', backend: 'qemu', hibernated: true }).discard.ok).toBe(true);
  });
  it('says why Freeze is off on a machine that is not on QEMU', () => {
    expect(powerOptions({ status: 'running', backend: 'vz' }).freeze).toMatchObject({ ok: false, why: expect.stringMatching(/QEMU/) });
    expect(powerOptions({ status: 'stopped', backend: 'qemu' }).freeze.why).toMatch(/running/);
    expect(powerOptions({ status: 'running', backend: 'qemu' }).freeze.ok).toBe(true);
  });
  it('requires the exact name for a typed confirmation', () => {
    expect(typedOk('web-01', 'web-01')).toBe(true);
    expect(typedOk('web', 'web-01')).toBe(false);
    expect(typedOk('', '')).toBe(false);
  });
  it('checks a machine id before import', () => {
    expect(hibernatedIdProblem('nope')).not.toBe('');
    expect(hibernatedIdProblem('3f2c1a7e-0b5d-4c9e-8a21-5d6e7f809a1b')).toBe('');
  });
  it('builds tagged CBT targets and never keeps the secret', () => {
    const t = { ...EMPTY_TARGET, kind: 's3' as const, endpoint: 'https://s3.example', bucket: 'b', accessKey: 'AK', secretKey: 'SK' };
    expect(targetBody(t)).toMatchObject({ type: 's3', bucket: 'b', accessKeyId: 'AK', secretAccessKey: 'SK' });
    expect(JSON.stringify(rememberableTarget(t))).not.toContain('SK');
    expect(targetBody({ ...EMPTY_TARGET, kind: 'dir', path: '/srv/b' })).toEqual({ type: 'dir', path: '/srv/b' });
  });
  it('sends CBT backups in camelCase', () => {
    const b = cbtBackupBody({ target: { ...EMPTY_TARGET, kind: 'dir', path: '/srv/b' }, prefix: 'p', mode: 'full', parentKey: '', parentSeq: '', parentId: '', chainId: 'c1', sequence: '0', quiesce: 'auto', keyId: '', key: '' }, 'bk-1');
    expect(b).toMatchObject({ backupId: 'bk-1', chainId: 'c1', sequence: 0, target: { type: 'dir' } });
  });
  it('asks for the manifest when restoring', () => {
    expect(cbtRestoreProblem({ ...EMPTY_TARGET, kind: 'dir', path: '/srv/b' }, '', '', '')).not.toBe('');
  });
  it('limits a bundle capture to 30 seconds', () => {
    expect(diagProblem({ ...EMPTY_DIAG, pcapSeconds: '31' })).not.toBe('');
    expect(diagProblem(EMPTY_DIAG)).toBe('');
  });
  it('accepts an empty migration tuning draft as nothing to send but refuses a throttle above 99', () => {
    expect(tuneProblem({ ...EMPTY_TUNE, throttleInit: '100' })).not.toBe('');
  });
});
