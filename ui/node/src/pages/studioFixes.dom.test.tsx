// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

// Forms that must refuse before they send, and controls that must be off: read-only sign-ins and what a Mac cannot do.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { limitsFor, sizeLimitProblem } from '../lib/sizeLimits';
import { sandboxNameProblem, ttlProblem } from '../lib/sandboxForm';
import { emptyTypeDraft, typeProblems } from '../lib/instancetypes';
import { dnsLabel, emptyDraft, validate } from './CreateMachine';

interface Fake { admin: boolean; vnet: boolean; configured: boolean; restoreError: string }
const reply = (status: number, body: unknown) => ({ ok: status < 300, status, statusText: String(status), json: async () => body, text: async () => JSON.stringify(body), headers: { get: () => 'application/json' } }) as unknown as Response;
function fake(over: Partial<Fake> = {}): Fake {
  const f: Fake = { admin: true, vnet: true, configured: true, restoreError: '', ...over };
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const path = String(url).replace(/^https?:\/\/[^/]+/, '').split('?')[0];
    if (path === '/v1/auth/whoami') return reply(200, { role: f.admin ? 'admin' : 'read-only' });
    if (!f.admin && ['/v1/volumes', '/v1/backups', '/v1/agents/sessions', '/v1/audit'].includes(path)) return reply(403, { error: 'admin role required' });
    if (path === '/v1/runtime/capabilities') return reply(200, { host: { vnet: f.vnet } });
    if (path === '/v1/images/catalog') return reply(200, { items: [], configured: f.configured });
    if (path === '/v1/vms/v1/snapshots') return reply(200, { snapshots: [{ tag: 'w', has_memory: true }] });
    if (path === '/v1/vms/v1/restore' && init?.method === 'POST') return reply(409, { error: f.restoreError });
    return reply(200, { items: [] });
  }));
  return f;
}

let root: { unmount: () => void } | null = null;
let actFn: (fn: () => Promise<void> | void) => Promise<void>;
const notify = vi.fn();
async function mount(module: string, name: string, props: Record<string, unknown> = {}) {
  vi.resetModules();
  const React = await import('react');
  const { createRoot } = await import('react-dom/client');
  actFn = React.act as unknown as typeof actFn;
  const mods: Record<string, () => Promise<unknown>> = { volumes: () => import('./Volumes'), images: () => import('./Images'), network: () => import('./NetworkTabs'), tabs: () => import('./tabs'), nodes: () => import('./NodePages'), agents: () => import('./Agents'), audit: () => import('./Audit') };
  const Comp = ((await mods[module]()) as Record<string, unknown>)[name];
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

beforeEach(() => { (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true; sessionStorage.setItem('fluxvm.token', 'demo'); notify.mockClear(); });
afterEach(async () => { await actFn?.(async () => root?.unmount()); root = null; document.body.innerHTML = ''; vi.unstubAllGlobals(); });

const disabled = async (name: RegExp, want: boolean) => { await waitFor(() => expect(button(name)?.disabled).toBe(want)); };

describe('read-only and unsupported controls', () => {
  const lists = [['volumes', 'VolumesPage', 'No volumes'], ['nodes', 'BackupsPage', 'No backups yet'], ['agents', 'AgentsPage', 'No agent sessions']] as const;
  it.each(lists)('%s says admin required to read-only, not that there is nothing', async (module, name, emptyTitle) => {
    fake({ admin: false });
    await mount(module, name);
    await waitText('Admin required');
    expect(text()).not.toContain(emptyTitle);
  });
  it.each(lists)('%s still says it is empty to an admin', async (module, name, emptyTitle) => {
    fake();
    await mount(module, name);
    await waitText(emptyTitle);
    expect(text()).not.toContain('Admin required');
  });
  it.each([false, true])('audit export follows the role (admin: %s)', async (admin) => {
    fake({ admin });
    await mount('audit', 'AuditPage');
    await disabled(/Export/, !admin);
    if (!admin) expect(button(/Export/)!.title).toContain('admin role');
  });
  it.each([/Import OVA/, /Build image/, /Clean up/])('the image catalog keeps %s off for read-only', async (label) => {
    fake({ admin: false });
    await mount('images', 'ImagesPage');
    await disabled(label, true);
  });

  it.each([['volumes', 'VolumesPage', /Create volume/], ['images', 'ImagesPage', /Add image/], ['network', 'VnetsTab', /New network/]] as const)('%s is off for read-only', async (module, name, label) => {
    fake({ admin: false });
    await mount(module, name);
    await disabled(label, true);
  });

  it('offers no virtual network where the host cannot make one', async () => {
    fake({ vnet: false });
    await mount('network', 'VnetsTab');
    await waitText('need a Linux host');
    await disabled(/New network/, true);
  });

  it('says there is no catalog before the form is opened', async () => {
    fake({ configured: false });
    await mount('images', 'ImagesPage');
    await waitText('no image catalog');
    await disabled(/Add image/, true);
  });
});

describe('forms', () => {
  it('shows why a restore was refused inside the dialog', async () => {
    fake({ restoreError: 'this Mac session is locked; nothing was changed' });
    await mount('tabs', 'ProtectTab', { vm: { id: 'v1', name: 'web', status: 'running', backend: 'vz', labels: {} } });
    await waitText('Start from this');
    await click(/Start from this/);
    await click(/Start from this/, true);
    await waitFor(() => expect(document.querySelector('[role="dialog"] [role="alert"]')?.textContent).toMatch(/locked/));
  });

  it('refuses a bad sandbox name and a negative time to live', () => {
    expect(sandboxNameProblem('bad name!')).toMatch(/Name/);
    expect(sandboxNameProblem('')).toBe('');
    expect(ttlProblem('-5')).toMatch(/0 or more/);
    expect(ttlProblem('0')).toBe('');
  });

  it('bounds sizes by the host', () => {
    const mac = limitsFor({ cpus: 10, memory_total_mib: 32768 }, true);
    const d = { ...emptyDraft(), name: 'a', image: 'b' };
    expect(validate({ ...d, vcpus: 999 }, 1)).toMatch(/At most 255 vCPUs/);
    expect(validate({ ...d, vcpus: 12 }, 1, mac)).toMatch(/At most 10 vCPUs/);
    expect(validate({ ...d, memory_mib: 99999999 }, 1, mac)).toMatch(/32768 MiB/);
    expect(validate({ ...d, memory_mib: 32768 }, 1, mac)).toBe('');
    expect(limitsFor({ cpus: 10, memory_total_mib: 32768 }, false).vcpus).toBe(255);
    expect(sizeLimitProblem({ vcpus: 1, memory_mib: 1024, disk: 1e9 }, mac)).toMatch(/disk/);
    expect(typeProblems({ ...emptyTypeDraft(), name: 'a', memory_mib: '99999999' }, mac).memory_mib).toMatch(/At most/);
    expect(typeProblems({ ...emptyTypeDraft(), name: 'a', vcpus: '13' }, mac).vcpus).toBe('At most 10 vCPUs on this host.');
    expect(typeProblems({ ...emptyTypeDraft(), name: 'a', vcpus: '13' }).vcpus).toBeUndefined();
    expect(typeProblems({ ...emptyTypeDraft(), name: 'a', max_vcpus: '13' }, mac).max_vcpus).toBe('At most 10 vCPUs on this host.');
    expect(typeProblems({ ...emptyTypeDraft(), name: 'a', max_vcpus: '10' }, mac).max_vcpus).toBeUndefined();
    expect(typeProblems({ ...emptyTypeDraft(), name: 'a', max_vcpus: '13' }).max_vcpus).toBeUndefined();
  });

  it('makes a hostname as the daemon does', () => {
    expect(dnsLabel('Web_1.test')).toBe('web-1-test');
    expect(dnsLabel('__')).toBe('fluxvm');
  });
});
