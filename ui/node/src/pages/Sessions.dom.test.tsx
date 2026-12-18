// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

// The "Your sessions" card in jsdom against a fake daemon: lists rows, never shows a secret, sends DELETE with the CSRF token.
import { afterEach, describe, expect, it, vi } from 'vitest';

const reply = (status: number, body: unknown) => ({ ok: status >= 200 && status < 300, status, statusText: String(status), json: async () => body, text: async () => JSON.stringify(body), headers: { get: () => 'application/json' } }) as unknown as Response;
const now = Math.floor(Date.now() / 1000);
const rows = [{ id: 'cur0123456789abc', created: now - 60, last_seen: now, current: true }, { id: 'oth0123456789abc', created: now - 7200, last_seen: now - 3600, current: false }];

let root: { unmount: () => void } | null = null;
afterEach(() => { root?.unmount(); root = null; document.body.innerHTML = ''; vi.unstubAllGlobals(); });

async function mount(status: number) {
  const calls: { url: string; method: string; headers: Record<string, string> }[] = [];
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    calls.push({ url: String(url), method: init?.method ?? 'GET', headers: (init?.headers ?? {}) as Record<string, string> });
    if ((init?.method ?? 'GET') === 'DELETE') return reply(200, { ok: true, revoked: 1 });
    if (String(url).endsWith('/v1/auth/session')) return reply(200, { authenticated: status === 200, csrf: 'csrf-token-for-test' });
    return status === 200 ? reply(200, { sessions: rows }) : reply(status, { error: 'x' });
  }));
  vi.resetModules();
  const React = await import('react');
  const { createRoot } = await import('react-dom/client');
  const core = await import('@fluxvm/ui-core');
  core.setCsrf('csrf-token-for-test');
  const { SessionsCard } = await import('./SessionsCard');
  const act = React.act as unknown as (fn: () => Promise<void> | void) => Promise<void>;
  const el = document.createElement('div');
  document.body.appendChild(el);
  const r = createRoot(el);
  root = r;
  const notify = vi.fn();
  await act(async () => { r.render(React.createElement(SessionsCard as never, { notify } as never)); });
  for (let i = 0; i < 6; i++) await act(async () => { await new Promise((res) => setTimeout(res, 5)); });
  return { el, calls, notify, act };
}

describe('Your sessions card', () => {
  it('lists the sessions, marks this device and shows no id or token text', async () => {
    const { el } = await mount(200);
    expect(el.textContent).toContain('Your sessions');
    expect(el.textContent).toContain('This device');
    expect(el.querySelectorAll('tbody tr').length).toBe(2);
    expect(el.textContent).not.toContain('0123456789abc');
    expect(el.textContent).not.toContain('csrf-token-for-test');
  });
  it('signs out other devices with a DELETE that carries the CSRF header', async () => {
    const { el, calls, act, notify } = await mount(200);
    const btn = [...el.querySelectorAll('button')].find((b) => b.textContent === 'Sign out other devices')!;
    await act(async () => { btn.click(); });
    const d = calls.find((c) => c.method === 'DELETE')!;
    expect(d.url).toBe('/v1/auth/sessions');
    expect(d.headers['X-CSRF-Token']).toBe('csrf-token-for-test');
    expect(notify).toHaveBeenCalledWith('Signed out 1 other device');
  });
  it('has no per-row button on the current session', async () => {
    const { el } = await mount(200);
    expect(el.querySelectorAll('tbody button').length).toBe(1);
  });
  it('renders nothing for a bearer-token or signed-out caller', async () => {
    const { el, calls } = await mount(401);
    expect(el.textContent).toBe('');
    expect(calls.some((c) => c.url.endsWith('/v1/auth/sessions'))).toBe(false);
  });
});
