// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { beforeEach, describe, expect, it } from 'vitest';
import { endedQuery, expirySoon, forgetSessionClock, hasCookieSession, noteActivity, noteSession, signInUrl } from './sessionClock';

const T0 = 1_700_000_000_000; // browser ms
const signedIn = { authenticated: true, idle_seconds: 240 * 60, max_seconds: 24 * 3600, expires_at: T0 / 1000 + 24 * 3600, now: T0 / 1000 };

beforeEach(() => forgetSessionClock());

describe('session clock', () => {
  it('knows nothing without a cookie session (bearer token, signed out)', () => {
    expect(hasCookieSession()).toBe(false);
    expect(expirySoon(T0)).toBeNull();
    noteSession({ authenticated: false }, T0);
    expect(hasCookieSession()).toBe(false);
    expect(endedQuery(T0)).toBe('');
  });

  it('warns only inside the last 5 minutes of the idle limit, and activity moves it', () => {
    noteSession(signedIn, T0);
    expect(expirySoon(T0 + 200 * 60_000)).toBeNull();
    const w = expirySoon(T0 + (240 * 60 - 299) * 1000)!;
    expect(w.kind).toBe('idle');
    expect(w.secondsLeft).toBe(299);
    noteActivity(T0 + 235 * 60_000);
    expect(expirySoon(T0 + 236 * 60_000)).toBeNull();
  });

  it('the absolute end wins when it comes first and is not moved by activity', () => {
    noteSession(signedIn, T0);
    const late = T0 + (24 * 3600 - 120) * 1000;
    noteActivity(late);
    const w = expirySoon(late)!;
    expect(w).toMatchObject({ kind: 'max', secondsLeft: 120, atMs: T0 + 24 * 3600 * 1000 });
    noteActivity(late + 60_000);
    expect(expirySoon(late + 60_000)!.secondsLeft).toBe(60);
  });

  it('corrects for a browser clock that differs from the daemon', () => {
    // The daemon is 10 minutes ahead of this browser.
    noteSession({ ...signedIn, now: T0 / 1000 + 600, expires_at: T0 / 1000 + 600 + 3600 }, T0);
    expect(expirySoon(T0 + 3600_000 - 100_000, 300)).toMatchObject({ kind: 'max', secondsLeft: 100 });
  });

  it('says why after a 401: the absolute limit once passed, else inactivity', () => {
    noteSession(signedIn, T0);
    expect(endedQuery(T0 + 5 * 3600_000)).toBe('ended=idle&n=240');
    expect(endedQuery(T0 + 25 * 3600_000)).toBe('ended=max&n=24');
  });

  it('builds a sign-in link that keeps the route and drops anything that is not a hash route', () => {
    expect(signInUrl({ hash: '#/machines/web?tab=disks' }, 'ended=idle&n=240')).toBe('./login.html?next=%23%2Fmachines%2Fweb%3Ftab%3Ddisks&ended=idle&n=240');
    expect(signInUrl({ hash: '' }, '')).toBe('./login.html');
    expect(signInUrl({ hash: '#/token' }, '')).toBe('./login.html');
    expect(signInUrl({ hash: '#javascript:alert(1)' }, '')).toBe('./login.html');
    expect(signInUrl({ hash: '#/' + 'a'.repeat(400) }, '')).toBe('./login.html');
  });
});
