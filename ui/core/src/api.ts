// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { forgetSessionClock, noteActivity, noteSession } from './sessionClock';
import { isUnreachable, markDaemonDown, markDaemonUp, setProbeUrl } from './restart';

// Typed fetch wrapper for the FluxVM REST API. The UI is served by the daemon itself (same origin), so there
// is no CORS; the bearer lives in sessionStorage (never in a URL) exactly like the legacy console.
const TOKEN_KEY = 'fluxvm.token';

export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}
export class Unauthorized extends ApiError {
  constructor(message = 'Sign in required') {
    super(401, 'UNAUTHORIZED', message);
  }
}

export const getToken = (): string => {
  try {
    return sessionStorage.getItem(TOKEN_KEY) || '';
  } catch {
    return '';
  }
};
export const setToken = (t: string): void => {
  try {
    if (t) sessionStorage.setItem(TOKEN_KEY, t);
    else sessionStorage.removeItem(TOKEN_KEY);
  } catch {
    /* ignore */
  }
};

/** `/console/...` → ''; behind a reverse proxy at `/flux/console/...` → '/flux'. */
export const apiBase = (): string => location.pathname.replace(/\/console(\/.*)?$/, '').replace(/\/+$/, '');

setProbeUrl(() => apiBase() + '/healthz');

type Listener = () => void;
const authListeners = new Set<Listener>();
export const onUnauthorized = (fn: Listener): (() => void) => {
  authListeners.add(fn);
  return () => authListeners.delete(fn);
};

/** CSRF token of a cookie (username/password) session; sent with every changing request when no bearer is in use. */
let csrfToken = '';
export const setCsrf = (t: string): void => {
  csrfToken = t;
};
/** The CSRF header a cookie session needs on a changing request that is made with `fetch` directly (empty with a bearer token). */
export const csrfHeader = (): Record<string, string> => (!getToken() && csrfToken ? { 'X-CSRF-Token': csrfToken } : {});

export interface AuthSession {
  login_enabled: boolean;
  login_blocked_reason?: string;
  setup_required?: boolean;
  authenticated: boolean;
  user?: string;
  role?: string;
  csrf?: string;
  version?: string;
  /** Sliding idle limit, seconds (signed-in cookie session only). */
  idle_seconds?: number;
  /** Absolute lifetime, seconds. */
  max_seconds?: number;
  /** Unix seconds when the session ends whatever its activity. */
  expires_at?: number;
  /** The daemon's clock, Unix seconds, to correct for this browser's. */
  now?: number;
}
/** What the daemon offers for signing in, and who is signed in by cookie (public endpoint). */
export const authSession = async (): Promise<AuthSession | null> => {
  try {
    const res = await fetch(apiBase() + '/v1/auth/session', { headers: { Accept: 'application/json' }, cache: 'no-store' });
    if (!res.ok) return null;
    const s = (await res.json()) as AuthSession;
    setCsrf(s.authenticated && s.csrf ? s.csrf : '');
    noteSession(s);
    return s;
  } catch {
    return null;
  }
};
/** Ends a cookie session on the server (best effort) and forgets the CSRF token. */
export const cookieSignOut = async (): Promise<void> => {
  try {
    await fetch(apiBase() + '/v1/auth/logout', { method: 'POST', headers: { 'X-CSRF-Token': csrfToken }, cache: 'no-store' });
  } catch {
    /* the cookie expires on its own */
  }
  setCsrf('');
  forgetSessionClock();
};

/** Headers added to every request (the fleet console sends `X-FluxVM-Console` so cookie sessions may change things). */
let defaultHeaders: Record<string, string> = {};
export const setDefaultHeaders = (h: Record<string, string>): void => {
  defaultHeaders = h;
};

export interface ReqOpts {
  body?: unknown;
  /** A body sent as it is (a file chunk), not as JSON. */
  raw?: BodyInit;
  text?: boolean;
  signal?: AbortSignal;
  headers?: Record<string, string>;
}

export async function request<T = unknown>(method: string, path: string, opts: ReqOpts = {}): Promise<T> {
  const headers: Record<string, string> = { Accept: 'application/json', ...defaultHeaders, ...opts.headers };
  const token = getToken();
  if (token) headers.Authorization = `Bearer ${token}`;
  else if (csrfToken && method !== 'GET' && method !== 'HEAD') headers['X-CSRF-Token'] = csrfToken;
  let body: BodyInit | undefined;
  if (opts.raw !== undefined) {
    headers['Content-Type'] = 'application/octet-stream';
    body = opts.raw;
  } else if (opts.body !== undefined) {
    headers['Content-Type'] = 'application/json';
    body = JSON.stringify(opts.body);
  }
  let res: Response;
  try {
    res = await fetch(apiBase() + path, { method, headers, body, signal: opts.signal, cache: 'no-store' });
  } catch (e) {
    // A refused or reset connection is what a restarting daemon looks like (an aborted request is not).
    if (!opts.signal?.aborted && isUnreachable(e)) markDaemonDown();
    throw e;
  }
  if (isUnreachable({ status: res.status })) markDaemonDown();
  else markDaemonUp();
  if (res.status !== 401 && !isUnreachable({ status: res.status })) noteActivity();
  if (res.status === 401) {
    authListeners.forEach((f) => f());
    throw new Unauthorized();
  }
  if (!res.ok) {
    let code = String(res.status);
    let msg = res.statusText || `HTTP ${res.status}`;
    try {
      const j = await res.json();
      if (j?.error) msg = j.error;
      if (j?.code) code = j.code;
    } catch {
      /* non-JSON error body */
    }
    throw new ApiError(res.status, code, msg);
  }
  if (res.status === 204) return undefined as T;
  if (opts.text) return (await res.text()) as T;
  const ct = res.headers.get('content-type') || '';
  return (ct.includes('json') ? await res.json() : await res.text()) as T;
}

export const api = {
  get: <T = unknown>(p: string, o?: ReqOpts) => request<T>('GET', p, o),
  post: <T = unknown>(p: string, body?: unknown, o?: ReqOpts) => request<T>('POST', p, { ...o, body }),
  put: <T = unknown>(p: string, body?: unknown, o?: ReqOpts) => request<T>('PUT', p, { ...o, body }),
  patch: <T = unknown>(p: string, body?: unknown, o?: ReqOpts) => request<T>('PATCH', p, { ...o, body }),
  del: <T = unknown>(p: string, o?: ReqOpts) => request<T>('DELETE', p, o),
};

// ---- domain types (only the fields the UI reads; the daemon returns more) ----
export type VmStatus = 'creating' | 'running' | 'stopped' | 'paused' | 'failed' | 'hibernated' | string;
export interface Vm {
  id: string;
  name: string;
  status: VmStatus;
  backend: string;
  guest_ip?: string | null;
  labels?: Record<string, string>;
  error?: string | null;
  request: { vcpus: number; memory_mib: number; network?: unknown; apple?: { init_config?: unknown; usernet?: { port_forwards?: unknown[] } | null; guest_os?: string }; qga?: { enabled?: boolean } | null; agent?: { enabled?: boolean } | null };
}
export interface Density {
  host_pressure_level?: string;
  [k: string]: unknown;
}
