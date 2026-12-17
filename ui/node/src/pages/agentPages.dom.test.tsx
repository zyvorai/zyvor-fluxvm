// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

// The agent session pages as a person meets them: the happy path, an empty list, the daemon's error text, a read-only sign-in and
// the destructive confirmations. fetch is a small route table; nothing else is mocked.
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetRole } from '../lib/gate';
import { ApprovalsTab, TokensPanel } from './AgentAccess';
import { FilesTab } from './AgentFiles';
import { Confirm, ShowOnce } from './agentUi';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Reply = { status?: number; body?: unknown };
type Handler = (url: string, init: RequestInit) => Reply | undefined;
let routes: Handler[] = [];
let readOnly = false; // what POST /v1/egress/check (the admin-only role probe) answers
let calls: { method: string; url: string; body: unknown }[] = [];
const respond = (r: Reply) => {
  const status = r.status ?? 200;
  return { ok: status < 400, status, statusText: String(status), headers: { get: () => 'application/json' }, json: async () => r.body ?? {}, text: async () => JSON.stringify(r.body ?? {}) } as unknown as Response;
};
beforeEach(() => {
  routes = [];
  calls = [];
  readOnly = false;
  resetRole();
  vi.stubGlobal('fetch', vi.fn(async (url: string, init: RequestInit = {}) => {
    if (String(url).endsWith('/v1/egress/check')) return respond(readOnly ? { status: 403, body: { error: 'admin role required' } } : { body: { allowed: false } });
    calls.push({ method: init.method ?? 'GET', url: String(url), body: init.body ? JSON.parse(String(init.body)) : undefined });
    for (const h of routes) { const r = h(String(url), init); if (r) return respond(r); }
    return respond({ status: 404, body: { error: 'no such route in the test: ' + url } });
  }));
});

let root: Root | null = null;
let host: HTMLElement;
const mount = async (el: React.ReactElement) => {
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
  await act(async () => { root!.render(el); });
  await settle();
};
const settle = async (n = 4) => { for (let i = 0; i < n; i++) await act(async () => { await new Promise((r) => setTimeout(r, 0)); }); };
afterEach(async () => { await act(async () => root?.unmount()); host?.remove(); root = null; vi.unstubAllGlobals(); });
const text = () => document.body.textContent ?? '';
const button = (name: string | RegExp) => [...document.querySelectorAll('button')].find((b) => (typeof name === 'string' ? (b.textContent ?? '').trim() === name || b.getAttribute('aria-label') === name : name.test((b.textContent ?? '') + (b.getAttribute('aria-label') ?? ''))))!;
const click = async (b: HTMLElement) => { await act(async () => { b.click(); }); await settle(); };
const type = async (el: HTMLInputElement | HTMLTextAreaElement, v: string) => {
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  await act(async () => { Object.getOwnPropertyDescriptor(proto, 'value')!.set!.call(el, v); el.dispatchEvent(new Event('input', { bubbles: true })); });
};
const notify = vi.fn();
const ID = 'a1b2c3d4-0000-0000-0000-000000000001';
const tokenRow = { id: '11111111-2222-3333-4444-555555555555', hash: 'sha256-must-never-render', ops: ['read', 'exec'], label: 'ci-runner', created_at: new Date(Date.now() - 60000).toISOString(), expires_at: new Date(Date.now() + 3.6e6).toISOString(), revoked: false };

describe('Confirm (a destructive action)', () => {
  it('keeps the action off until the exact word is typed', async () => {
    const onConfirm = vi.fn();
    await mount(<Confirm open title="Delete it?" body="gone for good" expect="delete me" action="Delete" onConfirm={onConfirm} onClose={() => {}} />);
    expect(button('Delete').disabled).toBe(true);
    await type(document.querySelector('input')!, 'delete');
    expect(button('Delete').disabled).toBe(true);
    await type(document.querySelector('input')!, 'delete me');
    expect(button('Delete').disabled).toBe(false);
    await click(button('Delete'));
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });
  it('without a word to type it is one plain button', async () => {
    await mount(<Confirm open title="Sure?" body="x" action="Go" danger={false} onConfirm={() => {}} onClose={() => {}} />);
    expect(button('Go').disabled).toBe(false);
    expect(document.querySelector('input')).toBeNull();
  });
});

describe('ShowOnce (a secret the daemon shows one time)', () => {
  it('shows it with a copy button and is gone when dismissed', async () => {
    const writeText = vi.fn(async () => {});
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    let shown = true;
    const el = () => (shown ? <ShowOnce label="The token" value="fxs_secret123" onDone={() => { shown = false; void root!.render(el()); }} /> : <p>done</p>);
    await mount(el());
    expect(text()).toContain('fxs_secret123');
    expect(text()).toContain('shown only now');
    await click(button('Copy'));
    expect(writeText).toHaveBeenCalledWith('fxs_secret123');
    await click(button('I have copied it'));
    expect(text()).not.toContain('fxs_secret123');
  });
});

describe('TokensPanel', () => {
  const list = (items: unknown[]): Handler => (u, i) => (u.endsWith('/tokens') && (i.method ?? 'GET') === 'GET' ? { body: { items } } : undefined);

  it('happy path: lists tokens without their hash, mints one and shows its secret only once', async () => {
    routes = [
      (u, i) => (u.endsWith('/tokens') && i.method === 'POST' ? { status: 201, body: { id: 'x', token: 'fxs_ONLY_ONCE', ops: ['read'], label: 'deploy' } } : undefined),
      list([tokenRow]),
    ];
    await mount(<TokensPanel id={ID} live notify={notify} />);
    expect(text()).toContain('ci-runner');
    expect(text()).not.toContain('sha256-must-never-render');
    await type(document.querySelector('input[type=text], input:not([type])') as HTMLInputElement, '3600');
    await click(button('Create token'));
    const post = calls.find((c) => c.method === 'POST')!;
    expect(post.body).toMatchObject({ ops: ['read', 'exec', 'files.read'], ttl_seconds: 3600 });
    expect(text()).toContain('fxs_ONLY_ONCE');
    await click(button('I have copied it'));
    expect(text()).not.toContain('fxs_ONLY_ONCE');
  });

  it('empty: says what tokens are', async () => {
    routes = [list([])];
    await mount(<TokensPanel id={ID} live notify={notify} />);
    expect(text()).toContain('No tokens');
  });

  it('error: shows the daemon text as it is', async () => {
    routes = [(u) => (u.endsWith('/tokens') ? { status: 500, body: { error: 'the token store is unreadable' } } : undefined)];
    await mount(<TokensPanel id={ID} live notify={notify} />);
    expect(text()).toContain('the token store is unreadable');
  });

  it('validation: refuses a lifetime the daemon would refuse, before sending it', async () => {
    routes = [list([])];
    await mount(<TokensPanel id={ID} live notify={notify} />);
    const ttl = [...document.querySelectorAll('input')].find((i) => i.getAttribute('inputmode') === 'numeric')!;
    await type(ttl, '999999');
    await click(button('Create token'));
    expect(text()).toContain('Use 1 to 86,400 seconds');
    expect(calls.some((c) => c.method === 'POST')).toBe(false);
  });

  it('role-denied: a read-only sign-in sees the reason and cannot press the button', async () => {
    readOnly = true;
    routes = [list([tokenRow])];
    await mount(<TokensPanel id={ID} live notify={notify} />);
    expect(text()).toContain('signed in as read-only');
    expect(button('Create token').disabled).toBe(true);
    expect(button('Create token').title).toMatch(/needs the admin role/);
    expect(button('Revoke').disabled).toBe(true);
  });

  it('revoking asks first and names what stops working', async () => {
    routes = [(u, i) => (i.method === 'DELETE' && u.includes('/tokens/') ? { status: 204 } : undefined), list([tokenRow])];
    await mount(<TokensPanel id={ID} live notify={notify} />);
    await click(button('Revoke'));
    expect(document.querySelector('[role=dialog]')!.textContent).toContain('stops working at once');
    expect(calls.some((c) => c.method === 'DELETE')).toBe(false);
    await click([...document.querySelectorAll('[role=dialog] button')].find((b) => b.textContent === 'Revoke token') as HTMLElement);
    expect(calls.find((c) => c.method === 'DELETE')!.url).toContain('/tokens/' + tokenRow.id);
  });
});

describe('ApprovalsTab', () => {
  const ap = { id: 'aaaaaaaa-0000-0000-0000-000000000001', kind: 'exec', summary: 'git push origin main', matched: 'git push*', state: 'pending', requested_at: new Date().toISOString() };
  it('approving shows the exact command first, then calls approve', async () => {
    routes = [(u, i) => (i.method === 'POST' && u.endsWith('/approve') ? { body: { ...ap, state: 'approved' } } : undefined), (u) => (u.endsWith('/approvals') ? { body: { items: [ap] } } : undefined)];
    await mount(<ApprovalsTab id={ID} notify={notify} />);
    await click(button('Approve'));
    expect(document.querySelector('[role=dialog]')!.textContent).toContain('git push origin main');
    await click([...document.querySelectorAll('[role=dialog] button')].find((b) => b.textContent === 'Approve') as HTMLElement);
    expect(calls.find((c) => c.method === 'POST')!.url).toContain(`/approvals/${ap.id}/approve`);
  });
  it('empty and role-denied', async () => {
    routes = [(u) => (u.endsWith('/approvals') ? { body: { items: [ap] } } : undefined)];
    readOnly = true;
    await mount(<ApprovalsTab id={ID} notify={notify} />);
    expect(button('Approve').disabled).toBe(true);
    expect(button('Deny').disabled).toBe(true);
  });
  it('empty list', async () => {
    routes = [(u) => (u.endsWith('/approvals') ? { body: { items: [] } } : undefined)];
    await mount(<ApprovalsTab id={ID} notify={notify} />);
    expect(text()).toContain('No approvals requested');
  });
});

describe('FilesTab', () => {
  const listing = (u: string) => (u.includes('/files?path=') ? { body: { entries: [{ name: 'a.txt', type: 'file', size: 4 }, { name: 'src', type: 'dir' }] } } : undefined);
  it('deleting a file needs its name typed, then sends the delete', async () => {
    routes = [(u, i) => (i.method === 'DELETE' ? { status: 204 } : undefined), (u) => listing(u)];
    await mount(<FilesTab id={ID} live notify={notify} />);
    await click(button('Delete a.txt'));
    const dlg = document.querySelector('[role=dialog]')!;
    expect(dlg.textContent).toContain('/workspace/a.txt');
    const del = () => [...document.querySelectorAll('[role=dialog] button')].find((b) => b.textContent === 'Delete') as HTMLButtonElement;
    expect(del().disabled).toBe(true);
    await type(dlg.querySelector('input')!, 'a.txt');
    await click(del());
    expect(calls.find((c) => c.method === 'DELETE')!.url).toContain('path=%2Fworkspace%2Fa.txt');
    expect(calls.find((c) => c.method === 'DELETE')!.url).not.toContain('recursive');
  });
  it('deleting a folder says everything inside goes and asks for recursive', async () => {
    routes = [(u, i) => (i.method === 'DELETE' ? { status: 204 } : undefined), (u) => listing(u)];
    await mount(<FilesTab id={ID} live notify={notify} />);
    await click(button('Delete src'));
    expect(document.querySelector('[role=dialog]')!.textContent).toContain('everything in it');
    await type(document.querySelector('[role=dialog] input') as HTMLInputElement, 'src');
    await click([...document.querySelectorAll('[role=dialog] button')].find((b) => b.textContent === 'Delete') as HTMLElement);
    expect(calls.find((c) => c.method === 'DELETE')!.url).toContain('recursive=true');
  });
  it('role-denied: delete and new file are off', async () => {
    readOnly = true;
    routes = [(u) => listing(u)];
    await mount(<FilesTab id={ID} live notify={notify} />);
    expect(button('Delete a.txt').disabled).toBe(true);
    expect(button('New file').disabled).toBe(true);
  });
  it('error: a folder that cannot be read says why', async () => {
    routes = [(u) => (u.includes('/files?path=') ? { status: 404, body: { error: '/workspace does not exist' } } : undefined)];
    await mount(<FilesTab id={ID} live notify={notify} />);
    expect(text()).toContain('/workspace does not exist');
  });
  it('a stopped session cannot be browsed', async () => {
    await mount(<FilesTab id={ID} live={false} notify={notify} />);
    expect(text()).toContain('not running');
  });
});
