// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Which role the signed-in session has, so a page can disable what it cannot do and say why (the daemon still enforces it).
// A cookie (username and password) session says its role; a bearer token does not, so it is asked the cheapest way the daemon
// offers: `POST /v1/egress/check` needs an admin and changes nothing (the Self-test page asks the same question).

import { ApiError, api, authSession, getToken, useShared } from '@fluxvm/ui-core';

export type Role = 'admin' | 'read-only' | 'unknown';

/** The role a cookie session reports; anything but `admin` is treated as read-only. */
export const roleOfSession = (role: string | undefined): Role => (role ? (role === 'admin' ? 'admin' : 'read-only') : 'unknown');

/** The role a probe answer means: it worked (admin), was refused 403 (read-only), or says nothing about it (unknown). */
export function roleOfProbe(err: unknown): Role {
  if (err == null) return 'admin';
  return err instanceof ApiError && err.status === 403 ? 'read-only' : 'unknown';
}

export async function detectRole(): Promise<Role> {
  if (!getToken()) {
    const s = await authSession();
    if (s?.authenticated) return roleOfSession(s.role);
  }
  try {
    await api.post('/v1/egress/check', { host: 'role-probe.invalid' });
    return 'admin';
  } catch (e) {
    return roleOfProbe(e);
  }
}

export const READ_ONLY_WHY = 'This sign-in is read-only. Sign in with an admin token or an admin user to change this.';

/** The shared role (one probe for every page), `null` until known. An unknown role leaves buttons enabled: the daemon decides. */
export function useRole(): { role: Role | null; canChange: boolean; why: string } {
  const { data } = useShared<Role>('role', detectRole, 300000);
  return { role: data, canChange: data !== 'read-only', why: data === 'read-only' ? READ_ONLY_WHY : '' };
}
