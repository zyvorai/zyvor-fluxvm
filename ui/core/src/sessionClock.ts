// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// When does this browser's cookie session end? The daemon says how long a session may idle and when it ends whatever its
// activity (`GET /v1/auth/session`: `idle_seconds`, `expires_at`, `now`; times only, never an id or token). Idle is sliding:
// every authenticated response moves it, so the browser tracks the last one it saw. This is an estimate (another tab's
// activity also keeps the session alive), which is why the banner only offers "Stay signed in", never anything destructive.

export const WARN_SECONDS = 300;

interface Clock {
  idleMs: number;
  /** Absolute end on this browser's clock (daemon time corrected for skew), or 0 when unknown. */
  endMs: number;
  maxSeconds: number;
  lastMs: number;
}
let clock: Clock | null = null;

interface Info {
  authenticated?: boolean;
  idle_seconds?: number;
  max_seconds?: number;
  expires_at?: number;
  now?: number;
}

/** Called with every `/v1/auth/session` answer. A signed-out or token answer forgets the clock. */
export function noteSession(s: Info | null, nowMs: number = Date.now()): void {
  if (!s || !s.authenticated || !s.idle_seconds) {
    clock = null;
    return;
  }
  const skew = typeof s.now === 'number' ? s.now * 1000 - nowMs : 0;
  clock = {
    idleMs: s.idle_seconds * 1000,
    endMs: typeof s.expires_at === 'number' ? s.expires_at * 1000 - skew : 0,
    maxSeconds: s.max_seconds ?? 0,
    lastMs: nowMs,
  };
}

/** Any authenticated response moves the daemon's idle limit, so move ours. */
export function noteActivity(nowMs: number = Date.now()): void {
  if (clock) clock.lastMs = nowMs;
}

export const hasCookieSession = (): boolean => clock !== null;
export const forgetSessionClock = (): void => {
  clock = null;
};

export type Expiry = { kind: 'idle' | 'max'; atMs: number; secondsLeft: number };

/** The limit that ends the session first, if it is within `warnSeconds`; otherwise null. */
export function expirySoon(nowMs: number = Date.now(), warnSeconds: number = WARN_SECONDS): Expiry | null {
  if (!clock) return null;
  const idleAt = clock.lastMs + clock.idleMs;
  const kind: 'idle' | 'max' = clock.endMs && clock.endMs <= idleAt ? 'max' : 'idle';
  const atMs = kind === 'max' ? clock.endMs : idleAt;
  const secondsLeft = Math.max(0, Math.ceil((atMs - nowMs) / 1000));
  return secondsLeft <= warnSeconds ? { kind, atMs, secondsLeft } : null;
}

/** Why a request answered 401 for a session this browser knew about: the query for the sign-in page, or '' (unknown). */
export function endedQuery(nowMs: number = Date.now()): string {
  if (!clock) return '';
  if (clock.endMs && nowMs >= clock.endMs) return `ended=max&n=${Math.round(clock.maxSeconds / 3600) || 1}`;
  return `ended=idle&n=${Math.max(1, Math.round(clock.idleMs / 60000))}`;
}

/** The sign-in page for the page the user is on (`loc.hash` is kept, so they come back to it), with why when known. */
export function signInUrl(loc: { hash: string }, why: string = endedQuery()): string {
  const q: string[] = [];
  if (/^#\/[^#]*$/.test(loc.hash) && loc.hash !== '#/token' && loc.hash.length <= 300) q.push('next=' + encodeURIComponent(loc.hash));
  if (why) q.push(why);
  return './login.html' + (q.length ? '?' + q.join('&') : '');
}
