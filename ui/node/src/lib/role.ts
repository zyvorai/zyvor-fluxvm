// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Which role the signed-in session has, so a page can disable what it cannot do and say why (the daemon still enforces it).
// A cookie (username and password) session says its role; a bearer token does not, so it asks `GET /v1/auth/whoami`. That is a
// read, so it leaves nothing in the audit log.

import { useEffect, useState } from 'react';
import { ApiError, api, authSession, getToken } from '@fluxvm/ui-core';

export type Role = 'admin' | 'read-only' | 'unknown';

/** The role a cookie session or `whoami` reports; anything but `admin` is treated as read-only. */
export const roleOfSession = (role: string | undefined): Role => (role ? (role === 'admin' ? 'admin' : 'read-only') : 'unknown');

/** What a refused question means: 403 is a session that may not change things, anything else says nothing about it. */
export function roleOfError(err: unknown): Role {
  return err instanceof ApiError && err.status === 403 ? 'read-only' : 'unknown';
}

export async function detectRole(): Promise<Role> {
  if (!getToken()) {
    const s = await authSession();
    if (s?.authenticated) return roleOfSession(s.role);
  }
  try {
    return roleOfSession((await api.get<{ role?: string }>('/v1/auth/whoami')).role);
  } catch (e) {
    return roleOfError(e);
  }
}

let cached: { token: string; role: Promise<Role> } | null = null;
/** Detects the role once per sign-in: signing in with another token asks again. */
export function loadRole(): Promise<Role> {
  const token = getToken();
  if (!cached || cached.token !== token) cached = { token, role: detectRole().catch(() => 'unknown' as Role) };
  return cached.role;
}
export const resetRole = (): void => { cached = null; };

export const READ_ONLY_WHY = 'This sign-in is read-only. Sign in with an admin token or an admin user to change this.';

/** The shared role, `null` until known. An unknown role leaves buttons enabled: the daemon decides. */
export function useRole(): { role: Role | null; canChange: boolean; why: string } {
  const [role, setRole] = useState<Role | null>(null);
  useEffect(() => {
    let live = true;
    void loadRole().then((r) => live && setRole(r));
    return () => { live = false; };
  }, []);
  return { role, canChange: role !== 'read-only', why: role === 'read-only' ? READ_ONLY_WHY : '' };
}
