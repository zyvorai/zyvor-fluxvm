// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { beforeEach, describe, expect, it, vi } from 'vitest';
import { ApiError } from '@fluxvm/ui-core';
import { errText, getRole, isRoleDenied, mayChange, probeRole, resetRole, setRole } from './agentRole';

const get = vi.hoisted(() => vi.fn());
vi.mock('@fluxvm/ui-core', async (orig) => ({ ...(await orig<typeof import('@fluxvm/ui-core')>()), api: { get } }));

beforeEach(() => { resetRole(); get.mockReset(); });

describe('role', () => {
  it('starts unknown, and unknown may change (the daemon decides)', () => {
    expect(getRole()).toBe('unknown');
    expect(mayChange(getRole())).toBe(true);
    expect(mayChange('read-only')).toBe(false);
    expect(mayChange('admin')).toBe(true);
  });
  it('learns read-only from the daemon refusing a role, and keeps its words', () => {
    const e = new ApiError(403, 'FORBIDDEN', 'admin role required');
    expect(isRoleDenied(e)).toBe(true);
    expect(errText(e)).toBe('admin role required');
    expect(getRole()).toBe('read-only');
  });
  it('does not take another 403 for the role', () => {
    const e = new ApiError(403, 'FORBIDDEN', 'the warm pool is host-wide; use a token without a tenant');
    expect(isRoleDenied(e)).toBe(false);
    errText(e);
    expect(getRole()).toBe('unknown');
  });
  it('learns admin from an admin-only read that works, read-only from one that is refused', async () => {
    get.mockResolvedValueOnce({});
    await probeRole('/v1/x');
    expect(getRole()).toBe('admin');
    resetRole();
    get.mockRejectedValueOnce(new ApiError(403, 'FORBIDDEN', 'admin role required'));
    await probeRole('/v1/x');
    expect(getRole()).toBe('read-only');
  });
  it('does not probe twice once the role is known', async () => {
    setRole('admin');
    await probeRole('/v1/x');
    expect(get).not.toHaveBeenCalled();
  });
});
