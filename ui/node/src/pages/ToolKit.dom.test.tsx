// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { api } from '@fluxvm/ui-core';
import { AdminButton, Loaded, TypedConfirm } from './ToolKit';
import { ImportHibernatedSheet } from './MachineImport';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
let host: HTMLDivElement;
let root: Root;
const render = (el: React.ReactNode) => act(async () => { root.render(el); });
const q = (s: string) => document.body.querySelector(s) as HTMLElement | null;
const btn = (t: string) => [...document.body.querySelectorAll('button')].find((b) => b.textContent?.includes(t)) as HTMLButtonElement | undefined;
const type = (i: HTMLInputElement, v: string) => act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(i, v); i.dispatchEvent(new Event('input', { bubbles: true })); });

beforeEach(() => { host = document.createElement('div'); document.body.appendChild(host); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); vi.restoreAllMocks(); });

describe('tool kit', () => {
  it('disables a change for a read-only role and says why', async () => {
    await render(<AdminButton admin={false} onClick={() => {}}>Save</AdminButton>);
    const b = btn('Save')!;
    expect(b.disabled).toBe(true);
    expect(b.title).toMatch(/read-only/i);
  });
  it('enables a change for an admin', async () => {
    await render(<AdminButton admin onClick={() => {}}>Save</AdminButton>);
    expect(btn('Save')!.disabled).toBe(false);
  });
  it('keeps a destructive action off until the name is typed', async () => {
    const go = vi.fn();
    await render(<TypedConfirm open title="Finish" expected="web-01" verb="Remove it" busy={false} onClose={() => {}} onConfirm={go}><p>x</p></TypedConfirm>);
    expect(btn('Remove it')!.disabled).toBe(true);
    await type(q('input') as HTMLInputElement, 'web-01');
    expect(btn('Remove it')!.disabled).toBe(false);
    await act(async () => btn('Remove it')!.click());
    expect(go).toHaveBeenCalled();
  });
  it('shows loading, error and empty states', async () => {
    await render(<Loaded loading={false} error={new Error('daemon said no')} empty emptyTitle="Nothing" emptyBody="b"><i /></Loaded>);
    expect(document.body.textContent).toContain('daemon said no');
    await render(<Loaded loading={false} empty emptyTitle="Nothing here" emptyBody="b"><i /></Loaded>);
    expect(document.body.textContent).toContain('Nothing here');
  });
});

describe('import a hibernated machine', () => {
  const id = '3f2c1a7e-0b5d-4c9e-8a21-5d6e7f809a1b';
  it('posts the id and reports the new machine', async () => {
    const post = vi.spyOn(api, 'post').mockResolvedValue({ id });
    const done = vi.fn();
    await render(<ImportHibernatedSheet open admin notify={() => {}} onClose={() => {}} onDone={done} />);
    await type(q('input') as HTMLInputElement, id);
    await act(async () => btn('Import')!.click());
    expect(post).toHaveBeenCalledWith('/v1/vms/import-hibernated', { id });
    expect(done).toHaveBeenCalledWith(id);
  });
  it('shows the daemon error plainly', async () => {
    vi.spyOn(api, 'post').mockRejectedValue(new Error(`VM ${id} already exists on this host`));
    await render(<ImportHibernatedSheet open admin notify={() => {}} onClose={() => {}} onDone={() => {}} />);
    await type(q('input') as HTMLInputElement, id);
    await act(async () => btn('Import')!.click());
    expect(document.body.textContent).toContain('already exists on this host');
  });
  it('is off for a read-only role', async () => {
    await render(<ImportHibernatedSheet open admin={false} notify={() => {}} onClose={() => {}} onDone={() => {}} />);
    expect(btn('Import')!.disabled).toBe(true);
  });
});
