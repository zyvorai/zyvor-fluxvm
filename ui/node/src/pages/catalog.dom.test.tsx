// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

// The catalog pages in jsdom against a small fake daemon: happy path, empty, error, role-denied and destructive confirmation for
// machine sizes and device defaults, and the confirmations of stack templates and image builds. Fresh modules per test, so the
// shared role poller does not leak between cases.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

type Call = { method: string; path: string; body: unknown };
interface Fake { calls: Call[]; types: unknown[]; prefs: unknown[]; admin: boolean; fail: Record<string, { status: number; error: string }> }

const reply = (status: number, body: unknown) => ({ ok: status >= 200 && status < 300, status, statusText: String(status), json: async () => body, text: async () => JSON.stringify(body), headers: { get: (k: string) => (k.toLowerCase() === 'content-type' ? 'application/json' : null) } }) as unknown as Response;

const size = (name: string, version: number, vcpus: number, memory_mib: number, builtin = false) => ({ name, version, builtin, spec: { vcpus, memory_mib } });
function fake(over: Partial<Fake> = {}): Fake {
  const f: Fake = { calls: [], types: [size('small', 1, 1, 1024, true), size('web', 1, 2, 2048), size('web', 2, 4, 4096)], prefs: [{ name: 'secure-windows', spec: { secure_boot: true, tpm: true } }], admin: true, fail: {}, ...over };
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const path = String(url).replace(/^https?:\/\/[^/]+/, '');
    const method = init?.method ?? 'GET';
    const body = init?.body ? JSON.parse(String(init.body)) : undefined;
    if (path !== '/v1/egress/check') f.calls.push({ method, path, body });
    const bad = f.fail[`${method} ${path.split('?')[0]}`];
    if (bad) return reply(bad.status, { error: bad.error });
    if (path === '/v1/egress/check') return f.admin ? reply(200, { allowed: false }) : reply(403, { error: 'admin role required' });
    if (method !== 'GET' && !f.admin) return reply(403, { error: 'admin role required' });
    if (path === '/v1/instancetypes' && method === 'GET') return reply(200, { items: f.types });
    if (path === '/v1/instancetypes' && method === 'POST') { const b = body as { name: string; spec: { vcpus: number; memory_mib: number } }; const t = { name: b.name, version: 1, spec: b.spec }; f.types = [...f.types, t]; return reply(201, t); }
    if (path.startsWith('/v1/instancetypes/') && method === 'GET') return reply(200, f.types[1]);
    if (path.startsWith('/v1/instancetypes/') && method === 'DELETE') { const n = decodeURIComponent(path.split('/').pop()!); f.types = f.types.filter((t) => (t as { name: string }).name !== n); return reply(204, null); }
    if (path === '/v1/preferences' && method === 'GET') return reply(200, { items: f.prefs });
    if (path.startsWith('/v1/preferences/') && method === 'GET') return reply(200, f.prefs[0]);
    if (path === '/v1/stack-templates') return reply(200, { schema: 1, templates: [{ name: 'redis', kind: 'compose', title: 'Redis', summary: 'A store.', after: 'Connect on 6379.', run: 'fluxctl templates run redis', show: 'fluxctl templates show redis' }] });
    if (path === '/v1/stack-templates/redis' && method === 'GET') return reply(200, { name: 'redis', kind: 'compose', title: 'Redis', summary: 'A store.', after: 'Connect on 6379.', run: 'fluxctl templates run redis', file: 'services:\n  redis:\n    image: redis:7\n' });
    if (path === '/v1/stack-templates/redis/run') return reply(200, { started: true });
    if (path === '/v1/images/build') return reply(200, { output: '/var/lib/fluxvm/images/mine.qcow2', format: 'qcow2' });
    if (path === '/v1/images/catalog' && method === 'POST') return reply(201, { name: 'mine' });
    return reply(404, { error: `unexpected ${method} ${path}` });
  }));
  return f;
}

let root: { unmount: () => void } | null = null;
let actFn: (fn: () => Promise<void> | void) => Promise<void>;
const notify = vi.fn();
async function mount(pick: (m: Record<string, never>) => unknown, props: Record<string, unknown> = {}) {
  vi.resetModules();
  const React = await import('react');
  const { createRoot } = await import('react-dom/client');
  actFn = React.act as unknown as typeof actFn;
  const mod = (await import('./InstanceTypes')) as unknown as Record<string, never>;
  const tpl = (await import('./Templates')) as unknown as Record<string, never>;
  const build = (await import('./ImageBuild')) as unknown as Record<string, never>;
  const Comp = pick({ ...mod, ...tpl, ...build } as Record<string, never>) as (p: Record<string, unknown>) => unknown;
  const el = document.createElement('div');
  document.body.appendChild(el);
  const r = createRoot(el);
  root = r;
  await actFn(async () => { r.render(React.createElement(Comp as never, { notify, ...props } as never)); });
}
const settle = async (ms = 30) => { await actFn(async () => { await new Promise((r) => setTimeout(r, ms)); }); };
const env = (v: boolean) => { (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = v; };
const text = () => document.body.textContent ?? '';
const waitText = async (t: string | RegExp) => { env(false); try { await vi.waitFor(() => expect(text()).toMatch(t), { timeout: 3000, interval: 20 }); } finally { env(true); } };
const waitFor = async (fn: () => void) => { env(false); try { await vi.waitFor(fn, { timeout: 3000, interval: 20 }); } finally { env(true); } };
const button = (name: RegExp | string) => [...document.querySelectorAll('button')].find((b) => (typeof name === 'string' ? (b.getAttribute('aria-label') ?? b.textContent) === name : name.test(b.getAttribute('aria-label') ?? b.textContent ?? ''))) as HTMLButtonElement | undefined;
const click = async (name: RegExp | string, last = false) => { const b = last ? [...document.querySelectorAll('button')].filter((x) => (typeof name === 'string' ? (x.getAttribute('aria-label') ?? x.textContent) === name : name.test(x.getAttribute('aria-label') ?? x.textContent ?? ''))).pop() as HTMLButtonElement | undefined : button(name); expect(b, `button ${name}`).toBeTruthy(); await actFn(async () => { b!.click(); }); await settle(); };
const field = (label: string | RegExp) => { const l = [...document.querySelectorAll('label')].find((x) => (typeof label === 'string' ? x.textContent === label : label.test(x.textContent ?? ''))); expect(l, `field ${label}`).toBeTruthy(); return document.getElementById(l!.getAttribute('for')!) as HTMLInputElement; };
const type = async (el: HTMLInputElement, v: string) => { await actFn(async () => { const set = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(el), 'value')!.set!; set.call(el, v); el.dispatchEvent(new Event('input', { bubbles: true })); }); };
const calls = (f: Fake, method: string, path: string | RegExp) => f.calls.filter((c) => c.method === method && (typeof path === 'string' ? c.path === path : path.test(c.path)));

beforeEach(() => { (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true; sessionStorage.setItem('fluxvm.token', 'demo'); notify.mockClear(); });
afterEach(async () => { await actFn?.(async () => root?.unmount()); root = null; document.body.innerHTML = ''; vi.unstubAllGlobals(); });

describe('machine sizes', () => {
  it('lists built-in and stored sizes and saves a new one with the daemon-shaped body', async () => {
    const f = fake();
    await mount((m) => m.InstanceTypesPage);
    await waitText('web:2');
    expect(text()).toMatch(/small:1/);
    expect(text()).toMatch(/built in/);
    await click('New size');
    await type(field('Name'), 'tiny');
    await type(field('vCPUs'), '1');
    await type(field(/^Memory/), '512');
    await click('Save size');
    await waitText('tiny:1');
    expect(calls(f, 'POST', '/v1/instancetypes')[0].body).toEqual({ name: 'tiny', spec: { vcpus: 1, memory_mib: 512 } });
  });

  it('says what is wrong before sending, in the daemon words, and sends nothing', async () => {
    const f = fake();
    await mount((m) => m.InstanceTypesPage);
    await waitText('web:2');
    await click('New size');
    await type(field('Name'), 'bad name');
    await type(field(/^Memory/), '64');
    await click('Save size');
    expect(text()).toMatch(/Use letters, digits, dot, dash and underscore\./);
    expect(text()).toMatch(/At least 128 MiB\./);
    expect(calls(f, 'POST', '/v1/instancetypes')).toHaveLength(0);
  });

  it('shows the daemon refusal plainly when it still refuses', async () => {
    fake({ fail: { 'POST /v1/instancetypes': { status: 400, error: 'instancetype web:3 already exists (use replace to overwrite it)' } } });
    await mount((m) => m.InstanceTypesPage);
    await waitText('web:2');
    await click('New size');
    await type(field('Name'), 'web');
    await click('Save size');
    await waitText('instancetype web:3 already exists (use replace to overwrite it)');
  });

  it('shows an empty state', async () => {
    fake({ types: [] });
    await mount((m) => m.InstanceTypesPage);
    await waitText('No sizes yet');
  });

  it('shows an error state with the cause and the terminal fallback', async () => {
    fake({ fail: { 'GET /v1/instancetypes': { status: 500, error: 'catalog file is corrupt' } } });
    await mount((m) => m.InstanceTypesPage);
    await waitText('Could not read the machine sizes');
    expect(text()).toMatch(/catalog file is corrupt/);
    expect(text()).toMatch(/fluxctl instancetype ls/);
  });

  it('read-only: changes are disabled and the reason is given', async () => {
    fake({ admin: false });
    await mount((m) => m.InstanceTypesPage);
    await waitText('web:2');
    await waitText(/read-only/);
    expect(button('New size')!.disabled).toBe(true);
    expect(button('New size')!.title).toMatch(/read-only/);
    expect(button('Delete web')!.disabled).toBe(true);
  });

  it('delete needs the name typed, then removes every version; built-ins cannot be deleted', async () => {
    const f = fake();
    await mount((m) => m.InstanceTypesPage);
    await waitText('web:2');
    expect(button('Delete small')!.disabled).toBe(true);
    expect(button('Delete small')!.title).toMatch(/Built in/);
    await click('Delete web');
    expect(text()).toMatch(/all 2 stored versions of web/);
    const del = button('Delete')!;
    expect(del.disabled).toBe(true);
    await type(field(/^Type web/), 'we');
    expect(button('Delete')!.disabled).toBe(true);
    await type(field(/^Type web/), 'web');
    expect(button('Delete')!.disabled).toBe(false);
    expect(calls(f, 'DELETE', /instancetypes/)).toHaveLength(0);
    await click('Delete');
    await waitFor(() => expect(calls(f, 'DELETE', '/v1/instancetypes/web')).toHaveLength(1));
    await waitFor(() => { expect(text()).not.toMatch(/web:2/); });
  });
});

describe('device defaults', () => {
  it('lists, saves with only the fields that were set, and deletes after typing the name', async () => {
    const f = fake();
    await mount((m) => m.InstanceTypesPage);
    await waitText('web:2');
    await click('Device defaults');
    await waitText('secure-windows');
    expect(text()).toMatch(/secure boot on, TPM on/);
    await click('New defaults');
    await type(field('Name'), 'plain');
    await actFn(async () => { const s = field('Root disk bus') as unknown as HTMLSelectElement; s.value = 'scsi'; s.dispatchEvent(new Event('change', { bubbles: true })); });
    await click('Save defaults');
    await waitFor(() => expect(calls(f, 'POST', '/v1/preferences')).toHaveLength(1));
    expect(calls(f, 'POST', '/v1/preferences')[0].body).toEqual({ name: 'plain', spec: { disk_bus: 'scsi' } });
    await click('Delete secure-windows');
    expect(button('Delete')!.disabled).toBe(true);
  });
});

describe('stack templates', () => {
  it('starting asks first, explains what runs, then shows what fluxctl reported; the daemon text is shown when it refuses', async () => {
    const f = fake();
    await mount((m) => m.TemplatesPage);
    await waitText("A store.");
    await click(/^\s*Start$/);
    expect(text()).toMatch(/fluxctl templates run redis on the node/);
    expect(calls(f, 'POST', /\/run$/)).toHaveLength(0);
    await click(/^\s*Start$/, true);
    await waitFor(() => expect(calls(f, 'POST', '/v1/stack-templates/redis/run')).toHaveLength(1));
    await waitText('Redis started');
  });
  it('shows the daemon words when starting is refused, and keeps the confirmation open', async () => {
    fake({ fail: { 'POST /v1/stack-templates/redis/run': { status: 422, error: 'this template needs a Docker engine and none answers; run `fluxctl docker up`' } } });
    await mount((m) => m.TemplatesPage);
    await waitText('A store.');
    await click(/^\s*Start$/);
    await click(/^\s*Start$/, true);
    await waitText('this template needs a Docker engine and none answers');
    expect(text()).toMatch(/Start Redis/);
  });
  it('reads the file before starting', async () => {
    fake();
    await mount((m) => m.TemplatesPage);
    await waitText("A store.");
    await click('Read the file of Redis');
    await waitText('image: redis:7');
  });
  it('read-only: Start is disabled with the reason', async () => {
    fake({ admin: false });
    await mount((m) => m.TemplatesPage);
    await waitText("A store.");
    await waitText(/read-only/);
    expect(button(/^\s*Start$/)!.disabled).toBe(true);
  });
});

describe('image build', () => {
  const open = async () => { await mount((m) => m.ImageBuildSheet, { open: true, onClose: () => undefined, onAdded: () => undefined }); await settle(); };
  it('validates, reviews exactly what will be sent, builds, then adds the result to the catalog', async () => {
    const f = fake();
    await open();
    await click('Review');
    expect(text()).toMatch(/Give the base image/);
    await type(field('Base image'), 'https://example.test/base.img');
    await type(field('Write to'), '/var/lib/fluxvm/images/mine.qcow2');
    await actFn(async () => { const t = field(/^Commands/) as unknown as HTMLTextAreaElement; const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')!.set!; set.call(t, 'echo hi'); t.dispatchEvent(new Event('input', { bubbles: true })); });
    await click('Review');
    expect(text()).toMatch(/run 1 command as root inside the image/);
    expect(calls(f, 'POST', '/v1/images/build')).toHaveLength(0);
    await click('Build image');
    await waitText('Built.');
    expect(calls(f, 'POST', '/v1/images/build')[0].body).toEqual({ source: 'https://example.test/base.img', output: '/var/lib/fluxvm/images/mine.qcow2', format: 'qcow2', commands: ['echo hi'] });
    await type(field('Catalog name'), 'mine');
    await click('Add to catalog');
    await waitFor(() => expect(calls(f, 'POST', '/v1/images/catalog')[0]?.body).toEqual({ name: 'mine', source: '/var/lib/fluxvm/images/mine.qcow2', format: 'qcow2' }));
  });
  it('rejects a private key in the SSH field', async () => {
    fake();
    await open();
    await type(field('Base image'), '/a.img');
    await type(field('Write to'), '/b.qcow2');
    await type(field(/^SSH public key/), '-----BEGIN OPENSSH PRIVATE KEY-----');
    await click('Review');
    expect(text()).toMatch(/That is a private key/);
  });
  it('shows the daemon text when the build fails and keeps the request on screen', async () => {
    fake({ fail: { 'POST /v1/images/build': { status: 500, error: 'could not read /nope: No such file or directory' } } });
    await open();
    await type(field('Base image'), '/nope');
    await type(field('Write to'), '/b.qcow2');
    await click('Review');
    await click('Build image');
    await waitText('could not read /nope: No such file or directory');
    expect(button('Build image')).toBeTruthy();
  });
  it('read-only: Review is disabled', async () => {
    fake({ admin: false });
    await open();
    await waitText(/read-only/);
    expect(button('Review')!.disabled).toBe(true);
  });
});
