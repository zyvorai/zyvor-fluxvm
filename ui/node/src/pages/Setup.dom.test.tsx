// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

// The first-run wizard in jsdom against a fake daemon that serves the REAL shapes (goldens written by the Rust tests).
// It must stay read-only: no form field, no password or token anywhere, and the commands are exactly the CLI ones.
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const golden = (n: string) => JSON.parse(fs.readFileSync(path.resolve(process.cwd(), '../dev/fixture', n), 'utf8')) as Record<string, unknown>;
const reply = (status: number, body: unknown) => ({ ok: status >= 200 && status < 300, status, statusText: String(status), json: async () => body, text: async () => JSON.stringify(body), headers: { get: (k: string) => (k.toLowerCase() === 'content-type' ? 'application/json' : null) } }) as unknown as Response;

type Routes = Record<string, { status: number; body: unknown }>;
const ok = (body: unknown) => ({ status: 200, body });
function serve(routes: Routes) {
  vi.stubGlobal('fetch', vi.fn(async (url: string) => {
    const p = String(url).replace(/^https?:\/\/[^/]+/, '').split('?')[0]!;
    const r = routes[p];
    return r ? reply(r.status, r.body) : reply(404, { error: 'not found' });
  }));
}

let root: { unmount: () => void } | null = null;
let actFn: (fn: () => Promise<void> | void) => Promise<void>;
const notify = vi.fn();
async function mount(pick: (m: Record<string, never>) => unknown) {
  vi.resetModules();
  const React = await import('react');
  const { createRoot } = await import('react-dom/client');
  actFn = React.act as unknown as typeof actFn;
  const m = (await import('./Setup')) as unknown as Record<string, never>;
  const Comp = pick(m) as (p: Record<string, unknown>) => unknown;
  const el = document.createElement('div');
  document.body.appendChild(el);
  const r = createRoot(el);
  root = r;
  await actFn(async () => { r.render(React.createElement(Comp as never, { notify } as never)); });
  for (let i = 0; i < 6; i++) await actFn(async () => { await new Promise((res) => setTimeout(res, 5)); });
  return el;
}

const session = (over: Record<string, unknown> = {}) => ({ login_enabled: false, setup_required: false, authenticated: false, version: '0.4.41', ...over });
const base = (over: Routes = {}): Routes => ({
  '/v1/auth/session': ok(session()),
  '/v1/setup/status': ok(golden('setup-status-linux.json')),
  '/v1/host/details': ok(golden('host-details-linux.json')),
  '/v1/environment': ok(golden('environment-linux.json')),
  ...over,
});
const cmds = (el: HTMLElement) => [...el.querySelectorAll('[data-testid="setup-cmd"]')].map((c) => c.textContent);

beforeEach(() => { localStorage.clear(); });
afterEach(() => { root?.unmount(); root = null; document.body.innerHTML = ''; vi.unstubAllGlobals(); });

describe('Setup page', () => {
  it('shows readiness, findings, sign-in off, loopback, with the commands to copy', async () => {
    serve(base());
    const el = await mount((m) => m.SetupPage);
    expect(el.textContent).toContain('Ready, with warnings');
    expect(el.textContent).toContain('Kubeza (k3s)');
    expect(el.querySelector('[data-testid="setup-step-3"]')?.getAttribute('data-state')).toBe('optional');
    expect(el.textContent).toContain('127.0.0.1:7788');
    const c = cmds(el);
    expect(c).toContain('sudo fluxctl --config /etc/fluxvm.toml user add admin --role admin');
    expect(c).toContain('sudo systemctl restart fluxvm');
    expect(c.some((x) => x?.startsWith('ssh -N -L 7788:127.0.0.1:7788'))).toBe(true);
    expect(c.some((x) => x?.includes('studio publish') && x.includes('--apply'))).toBe(true);
  });
  it('is read-only: no form field and no password or token in the page', async () => {
    serve(base({ '/v1/auth/session': ok(session({ setup_required: true })) }));
    const el = await mount((m) => m.SetupPage);
    expect(el.querySelectorAll('input, textarea, select, form').length).toBe(0);
    expect(el.textContent).not.toMatch(/password:|token:|Bearer /i);
    expect(el.querySelector('[data-testid="setup-step-3"]')?.getAttribute('data-state')).toBe('todo');
    expect(el.textContent).toContain('nobody has been added yet');
  });
  it('is done once sign-in is on: no first-user commands', async () => {
    serve(base({ '/v1/auth/session': ok(session({ login_enabled: true })) }));
    const el = await mount((m) => m.SetupPage);
    expect(el.querySelector('[data-testid="setup-step-3"]')?.getAttribute('data-state')).toBe('done');
    expect(cmds(el).some((c) => c?.includes('user add admin'))).toBe(false);
    expect(el.textContent).toContain('Setup finished');
  });
  it('macOS: launchd restart, no sudo, manual proxy', async () => {
    serve(base({ '/v1/setup/status': ok({ ...golden('setup-status-linux.json'), platform: 'macos', service_manager: 'launchd' }), '/v1/host/details': ok(golden('host-details-macos.json')) }));
    const el = await mount((m) => m.SetupPage);
    const c = cmds(el);
    expect(c).toContain('fluxctl user add admin --role admin');
    expect(c).toContain('launchctl kickstart -k gui/$(id -u)/dev.zyvor.fluxvm');
    expect(c).toContain('brew services restart zyvorai/tap/fluxvm');
    expect(c).toContain('launchctl list | grep -i fluxvm');
    expect(el.textContent).toContain('Installed by Homebrew');
    expect(c.some((x) => x?.includes('studio publish'))).toBe(false);
    expect(el.textContent).toContain('Caddy');
  });
  it('an older daemon without /v1/setup/status still gets the tunnel and says why', async () => {
    const r = base(); delete r['/v1/setup/status'];
    serve(r);
    const el = await mount((m) => m.SetupPage);
    expect(el.querySelector('[data-testid="setup-status-problem"]')?.textContent).toContain('older than Studio');
    expect(el.textContent).toContain('ssh -N -L 7788:127.0.0.1:7788');
  });
  it('a failing host read does not hide the rest', async () => {
    serve(base({ '/v1/host/details': { status: 500, body: { error: 'boom' } } }));
    const el = await mount((m) => m.SetupPage);
    expect(el.querySelector('[data-testid="setup-host-problem"]')).toBeTruthy();
    expect(cmds(el).length).toBeGreaterThan(0);
  });
  it('non-loopback without TLS warns that password sign-in is refused', async () => {
    serve(base({ '/v1/setup/status': ok({ ...golden('setup-status-linux.json'), listen: '0.0.0.0:7788', listen_loopback: false }) }));
    const el = await mount((m) => m.SetupPage);
    expect(el.textContent).toContain('refuses password sign-in');
  });
});

describe('Home card', () => {
  it('appears while setup is incomplete and can be hidden', async () => {
    serve(base());
    const el = await mount((m) => m.SetupHomeCard);
    expect(el.querySelector('[data-testid="setup-home"]')).toBeTruthy();
    await actFn(async () => { (el.querySelector('button[aria-label="Hide this card"]') as HTMLButtonElement).click(); });
    expect(el.querySelector('[data-testid="setup-home"]')).toBeNull();
    expect(localStorage.getItem('fluxvm.setup.hidden')).toBe('1');
  });
  it('is absent once the host is ready and sign-in is on', async () => {
    serve(base({ '/v1/auth/session': ok(session({ login_enabled: true })) }));
    const el = await mount((m) => m.SetupHomeCard);
    expect(el.querySelector('[data-testid="setup-home"]')).toBeNull();
  });
});
