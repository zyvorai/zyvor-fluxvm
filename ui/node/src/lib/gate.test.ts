// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { DENIED, canChange, denied } from './gate';
import { roleOfSession } from './role';

describe('gate', () => {
  it('reads the role of a cookie session', () => {
    expect(roleOfSession('admin')).toBe('admin');
    expect(roleOfSession('read-only')).toBe('read-only');
    expect(roleOfSession('readonly')).toBe('read-only');
  });
  it('does not guess for a bearer token or a signed-out session', () => {
    expect(roleOfSession(undefined)).toBe('unknown');
  });
  it('only a known read-only role loses the controls, and says why', () => {
    expect(canChange('admin')).toBe(true);
    expect(canChange('unknown')).toBe(true);
    expect(canChange('read-only')).toBe(false);
    expect(denied('read-only')).toBe(DENIED);
    expect(denied('admin')).toBeUndefined();
  });
});
