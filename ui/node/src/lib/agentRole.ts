// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Which role the signed-in person has, so a page can disable what they cannot do and say why. A password (cookie) sign-in
// says its role; a bearer token does not, so it is learned from the first admin-only answer: a 403 "admin role required"
// marks the sign-in read-only, and an admin-only read that works marks it admin. Unknown is treated as allowed: the daemon
// is the authority and its own error text is shown plainly.
import { useSyncExternalStore } from 'react';
import { ApiError, api, authSession, getToken } from '@fluxvm/ui-core';

export type Role = 'admin' | 'read-only' | 'unknown';
export const ADMIN_WHY = 'Your sign-in has the read-only role. Changing this needs an admin.';

let role: Role = 'unknown';
let cookieAsked = false;
const subs = new Set<() => void>();
export function setRole(r: Role): void {
  if (r === role) return;
  role = r;
  subs.forEach((f) => f());
}
export const getRole = (): Role => role;
export const resetRole = (): void => {
  role = 'unknown';
  cookieAsked = false;
};

/** An admin-only route answered 403 because of the role (not for another reason such as a tenant limit). */
export const isRoleDenied = (e: unknown): boolean => e instanceof ApiError && e.status === 403 && /admin role required/i.test(e.message);

/** The text of an error for a toast; also learns the role from it. */
export function errText(e: unknown): string {
  if (isRoleDenied(e)) setRole('read-only');
  return e instanceof Error ? e.message : String(e);
}

/** A password sign-in names its role. No-op for a bearer token (it would only add a request that fails). */
export async function loadCookieRole(): Promise<void> {
  if (cookieAsked || getToken()) return;
  cookieAsked = true;
  const s = await authSession();
  if (s?.authenticated && s.role) setRole(s.role === 'admin' ? 'admin' : 'read-only');
}

/** Reads one admin-only route once to learn the role; `path` must be a GET the daemon limits to admins. */
export async function probeRole(path: string): Promise<void> {
  if (role !== 'unknown') return;
  try {
    await api.get(path);
    if (role === 'unknown') setRole('admin');
  } catch (e) {
    errText(e);
  }
}

const subscribe = (f: () => void) => {
  subs.add(f);
  return () => subs.delete(f);
};
export const useRole = (): Role => useSyncExternalStore(subscribe, getRole, getRole);
/** Whether to offer a changing action. Unknown is allowed; the daemon decides. */
export const mayChange = (r: Role): boolean => r !== 'read-only';
