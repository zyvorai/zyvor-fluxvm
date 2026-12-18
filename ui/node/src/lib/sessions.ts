// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// "Your sessions": the signed-in user's own cookie sessions, from `GET /v1/auth/sessions`. The daemon never sends a
// session id, cookie or CSRF token, only an opaque short `id`. These calls use `fetch` directly so a 401 here (a bearer
// token, or a session that just ended) does not trigger the global sign-out handler.
import { apiBase, authSession, csrfHeader } from '@fluxvm/ui-core';

export interface OwnSession {
  id: string;
  created: number;
  last_seen: number;
  current: boolean;
}

export const parseSessions = (j: unknown): OwnSession[] => {
  const rows = (j as { sessions?: unknown } | null)?.sessions;
  if (!Array.isArray(rows)) return [];
  return rows
    .filter((r): r is Record<string, unknown> => !!r && typeof r === 'object' && typeof (r as { id?: unknown }).id === 'string')
    .map((r) => ({ id: String(r.id), created: Number(r.created) || 0, last_seen: Number(r.last_seen) || 0, current: r.current === true }));
};

/** The other sessions of this user (those "Sign out other devices" would end). */
export const otherSessions = (rows: OwnSession[]): OwnSession[] => rows.filter((s) => !s.current);

/** Epoch seconds from the daemon to the milliseconds `ago()` takes. */
export const secToMs = (s: number): number => s * 1000;

/** `null` when there is no cookie session to list (bearer token, signed out, or an older daemon). */
export async function listSessions(): Promise<OwnSession[] | null> {
  try {
    // Ask the public endpoint first, so a bearer-token or signed-out caller makes no request that answers 401.
    if (!(await authSession())?.authenticated) return null;
    const res = await fetch(apiBase() + '/v1/auth/sessions', { headers: { Accept: 'application/json' }, cache: 'no-store' });
    if (!res.ok) return null;
    return parseSessions(await res.json());
  } catch {
    return null;
  }
}

async function done(res: Response): Promise<number> {
  if (!res.ok) throw new Error(res.status === 403 ? 'Reload the page and try again' : `Could not sign out (${res.status})`);
  const j = (await res.json().catch(() => ({}))) as { revoked?: number };
  return j.revoked ?? 0;
}

const delHeaders = (): Record<string, string> => ({ Accept: 'application/json', ...csrfHeader() });

export const revokeSession = async (id: string): Promise<number> =>
  done(await fetch(apiBase() + `/v1/auth/sessions/${encodeURIComponent(id)}`, { method: 'DELETE', headers: delHeaders(), cache: 'no-store' }));
export const revokeOthers = async (): Promise<number> =>
  done(await fetch(apiBase() + '/v1/auth/sessions', { method: 'DELETE', headers: delHeaders(), cache: 'no-store' }));
