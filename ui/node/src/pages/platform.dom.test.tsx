// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

// The Platform, Network and Host pages: what each view shows for data, nothing and a refusal, and that every change waits for the
// name of the thing typed again. The daemon is a stub `fetch`; nothing here is a model of a real host.
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { renderToStaticMarkup } from 'react-dom/server';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { resetRole } from '../lib/gate';
import { GpusTab, MdevView, StorageTab, StorageView, CapabilityTable } from './HostHw';
import { HistoryView, FlowTable, SessionTable } from './NetworkObserve';
import { MacDiskView } from './MacDisk';
import { TypedConfirm } from './hw';
import { RefreshDns } from './NetworkMore';

(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const GiB = 1073741824;
const usage = (g: number) => ({ allocated_bytes: g * GiB, logical_bytes: g * GiB, files: 3 });
const report = { volume: { path: '/var/lib/fluxvm', total_bytes: 100 * GiB, free_bytes: 10 * GiB }, vms: [{ vm_id: 'a', name: 'small', status: 'running', disk: usage(1), other: usage(0) }, { vm_id: 'b', name: 'big', status: 'stopped', disk: usage(20), other: usage(2) }], branches: [], images: usage(5), state_dir: usage(28), note: 'Shared blocks are counted twice.' };

describe('storage view', () => {
  it('shows the volume, a warning tone near full, and the biggest holder first', () => {
    const html = renderToStaticMarkup(<StorageView r={report} />);
    expect(html).toContain('90 GiB used of 100 GiB');
    expect(html).toContain('fx-tone-warn');
    expect(html.indexOf('big')).toBeLessThan(html.indexOf('small'));
    expect(html).toContain('Downloaded base images');
    expect(html).toContain('Shared blocks are counted twice.');
  });
  it('says so when nothing is stored and when the volume cannot be read', () => {
    const html = renderToStaticMarkup(<StorageView r={{ ...report, volume: { path: '/x', total_bytes: null, free_bytes: null }, vms: [], images: usage(0) }} />);
    expect(html).toContain('Nothing stored yet');
    expect(html).toContain('could not read the size of this volume');
  });
});

const inv = { parents: [{ parent: '0000:41:00.0', pci: true, types: [{ id: 'nvidia-558', name: 'L40-12Q', available_instances: 2, framebuffer_mib: 12288 }] }], instances: [{ uuid: 'u-used', parent: '0000:41:00.0', type_id: 'nvidia-558', allocated: true, held: false }, { uuid: 'u-free', parent: '0000:41:00.0', type_id: 'nvidia-558', allocated: false, held: false }] };
const noop = () => undefined;
describe('mediated devices view', () => {
  it('lists devices, and a device a machine holds cannot be removed (with the reason)', () => {
    const html = renderToStaticMarkup(<MdevView inv={inv} allowed busy="" onCreate={noop} onRemove={noop} />);
    expect(html).toContain('u-used');
    expect(html).toMatch(/aria-label="Remove u-used"[^>]*disabled=""[^>]*title="A machine lists this device\."/);
    expect(html).not.toMatch(/aria-label="Remove u-free"[^>]*disabled/);
  });
  it('is honest when the host has none', () => {
    const html = renderToStaticMarkup(<MdevView inv={{ parents: [], instances: [] }} allowed busy="" onCreate={noop} onRemove={noop} />);
    expect(html).toContain('No mediated devices');
    expect(html).toMatch(/New device<\/button>/);
    expect(html).toMatch(/disabled=""[^>]*>[^<]*<svg[^>]*><\/svg> New device|New device/);
  });
  it('a read-only role loses the actions and is told why', () => {
    const html = renderToStaticMarkup(<MdevView inv={inv} allowed={false} busy="" onCreate={noop} onRemove={noop} />);
    expect(html).toContain('needs the admin role');
    expect(html).toMatch(/aria-label="Remove u-free"[^>]*disabled=""/);
  });
});

describe('Apple capability table', () => {
  it('says why a feature is not available here', () => {
    const html = renderToStaticMarkup(<CapabilityTable data={{ os_version: '26.1', probed: true, items: [{ feature: 'bridged networking', supported: true, note: 'x', min_macos: 14, available_here: false, reason: 'needs a signed runner' }] }} />);
    expect(html).toContain('macOS 26.1');
    expect(html).toContain('not here');
    expect(html).toContain('needs a signed runner');
  });
  it('is honest when the host reports nothing', () => expect(renderToStaticMarkup(<CapabilityTable data={{}} />)).toContain('reports no capability table'));
});

describe('network observe views', () => {
  it('empty flows and empty history explain themselves', () => {
    expect(renderToStaticMarkup(<FlowTable flows={[]} names={{}} />)).toContain('No flows match');
    expect(renderToStaticMarkup(<HistoryView windows={[]} />)).toContain('No history yet');
  });
  it('a flow shows the machine by name, the verdict and the reason', () => {
    const f = { id: 1, vm_id: 'vm-0', proto: 'tcp', client: { ip: '10.0.2.15', port: 5000 }, server: { ip: '203.0.113.9', port: 25 }, direction: 'outbound' as const, first_seen_us: 1, last_seen_us: 2, packets_c2s: 1, packets_s2c: 0, bytes_c2s: 180, bytes_s2c: 0, verdict: 'denied', drop_reason: 'tcp/25 not allowed' };
    const html = renderToStaticMarkup(<FlowTable flows={[f]} names={{ 'vm-0': 'web-01' }} />);
    expect(html).toContain('web-01');
    expect(html).toContain('203.0.113.9:25/tcp');
    expect(html).toContain('denied');
    expect(html).toContain('tcp/25 not allowed');
  });
  it('capture sessions: empty, running, and a denied role cannot stop', () => {
    expect(renderToStaticMarkup(<SessionTable sessions={[]} names={{}} allowed busy="" onStop={noop} />)).toContain('No capture running');
    const s = { vm: 'vm-0', filter: { port: 443 }, active: true, started_us: 1, expires_us: (Date.now() + 60000) * 1000, snaplen: 256, packets: 12, bytes: 4000, matched: 12, overwritten: 0 };
    const html = renderToStaticMarkup(<SessionTable sessions={[s]} names={{ 'vm-0': 'web-01' }} allowed={false} busy="" onStop={noop} />);
    expect(html).toContain('port 443');
    expect(html).toMatch(/disabled=""[^>]*>.*Stop/);
  });
});

describe('Mac disk view', () => {
  it('shows what a prune would free and that Studio does not prune', () => {
    const html = renderToStaticMarkup(<MacDiskView notify={noop} d={{ schema: 1, disk: { free_bytes: 20 * GiB, total_bytes: 100 * GiB }, images_bytes: 5 * GiB, instances: { count: 1, bytes: 9 * GiB, stopped: [{ name: 'old', bytes: 4 * GiB }] }, volumes: [{ name: 'scratch', bytes: GiB, used_by: [] }], prune_preview: { would_free_bytes: 4 * GiB, with_volumes_would_free_bytes: 5 * GiB, note: 'Upper bound' }, fluxctl: { df: 'fluxctl mac system df', prune_preview: 'fluxctl mac system prune --dry-run', prune: 'fluxctl mac system prune --all' } }} />);
    expect(html).toContain('80 GiB used of 100 GiB');
    expect(html).toContain('old');
    expect(html).toContain('nothing (would be pruned with --volumes)');
    expect(html).toContain('Studio only shows this');
  });
});

// ---- interaction: a stub daemon -----------------------------------------------------------------------------------------------------

let root: Root;
let host: HTMLElement;
let calls: { method: string; url: string; body?: unknown }[];
let session: Record<string, unknown>;
let replies: Record<string, (body: unknown) => { status?: number; body?: unknown }>;
const gpu = { bdf: '0000:41:00.0', vendor: 'NVIDIA', driver: 'nvidia', iommu_group: 28, iommu_members: ['0000:41:00.0'], group_bound_to_vfio: false, group_held: false };

beforeEach(() => {
  resetRole();
  sessionStorage.clear();
  calls = [];
  session = { authenticated: true, role: 'admin', login_enabled: true };
  replies = {
    'GET /v1/auth/session': () => ({ body: session }),
    'GET /v1/host/gpus': () => ({ body: { items: [gpu] } }),
    'GET /v1/host/gpus/health': () => ({ body: { items: [] } }),
    'GET /v1/host/gpus/preflight': () => ({ body: { iommu_enabled: true, vfio_pci_loaded: true, gpu_count: 1, issues: ['0000:41:00.0 may drive the console'] } }),
    'GET /v1/host/mdev': () => ({ body: { parents: [], instances: [] } }),
    'POST /v1/host/gpus/bind': () => ({ body: { bdf: gpu.bdf, iommu_group: 28, members: [gpu.bdf], previous_drivers: {} } }),
    'GET /v1/host/storage': () => ({ status: 500, body: { error: 'statvfs failed' } }),
    'POST /v1/network/refresh-dns': () => ({ body: { refreshed: 1 } }),
  };
  vi.stubGlobal('fetch', vi.fn(async (url: string, init?: RequestInit) => {
    const method = init?.method ?? 'GET';
    const body = init?.body ? JSON.parse(String(init.body)) : undefined;
    const path = String(url).split('?')[0];
    calls.push({ method, url: path, body });
    const r = replies[`${method} ${path}`]?.(body) ?? { status: 404, body: { error: 'missing' } };
    const status = r.status ?? 200;
    return { ok: status < 400, status, statusText: '', headers: { get: () => 'application/json' }, json: async () => r.body, text: async () => JSON.stringify(r.body) } as unknown as Response;
  }));
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const settle = async () => { for (let i = 0; i < 6; i++) await act(async () => { await new Promise((r) => setTimeout(r, 0)); }); };
const mount = async (el: React.ReactElement) => { await act(async () => root.render(el)); await settle(); };
const button = (name: RegExp) => [...document.querySelectorAll('button')].find((b) => name.test(b.textContent ?? '') || name.test(b.getAttribute('aria-label') ?? '')) as HTMLButtonElement;
const type = async (input: HTMLInputElement, v: string) => {
  await act(async () => {
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
    set.call(input, v);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
};

describe('storage page', () => {
  it('shows the daemon\'s refusal plainly and offers a retry', async () => {
    await mount(<StorageTab />);
    expect(host.textContent).toContain('Could not read storage: statvfs failed');
    expect(button(/Retry/)).toBeTruthy();
  });
});

describe('GPU bind', () => {
  it('previews first, and binds only after the device address is typed', async () => {
    await mount(<GpusTab notify={noop} />);
    expect(host.textContent).toContain('0000:41:00.0');
    await act(async () => button(/Bind to vfio/).click());
    await settle();
    expect(document.body.textContent).toContain('may drive the console');
    expect(calls.some((c) => c.url === '/v1/host/gpus/preflight')).toBe(true);
    const go = button(/^Bind GPU$/);
    expect(go.disabled).toBe(true);
    const input = document.querySelector('input[aria-label="Confirm by typing"]') as HTMLInputElement;
    await type(input, '0000:41:00');
    expect(button(/^Bind GPU$/).disabled).toBe(true);
    await type(input, '0000:41:00.0');
    expect(button(/^Bind GPU$/).disabled).toBe(false);
    expect(calls.some((c) => c.method === 'POST')).toBe(false);
    await act(async () => button(/^Bind GPU$/).click());
    await settle();
    expect(calls.find((c) => c.method === 'POST' && c.url === '/v1/host/gpus/bind')?.body).toEqual({ bdf: '0000:41:00.0' });
  });
  it('a read-only session cannot start a bind, and the button says why', async () => {
    session = { authenticated: true, role: 'read-only' };
    await mount(<GpusTab notify={noop} />);
    const b = button(/Bind to vfio/);
    expect(b.disabled).toBe(true);
    expect(b.title).toMatch(/admin role/);
    expect(host.textContent).toContain('needs the admin role');
  });
  it('says so when the host has no GPU', async () => {
    replies['GET /v1/host/gpus'] = () => ({ body: { items: [] } });
    await mount(<GpusTab notify={noop} />);
    expect(host.textContent).toContain('No GPUs found');
  });
});

describe('typed confirmation', () => {
  it('keeps the action off until the name matches, ignoring case and spaces', async () => {
    const onConfirm = vi.fn();
    await mount(<TypedConfirm open title="Remove" expect="Dev-A1" verb="Remove node" onConfirm={onConfirm} onClose={noop} />);
    expect(button(/Remove node/).disabled).toBe(true);
    await type(document.querySelector('input') as HTMLInputElement, ' dev-a1 ');
    expect(button(/Remove node/).disabled).toBe(false);
    await act(async () => button(/Remove node/).click());
    expect(onConfirm).toHaveBeenCalledOnce();
  });
  it('asks what to change first when there is nothing to type yet', async () => {
    await mount(<TypedConfirm open title="Capture" expect="" verb="Start" onConfirm={noop} onClose={noop} />);
    expect(document.body.textContent).toContain('Choose what to change first');
    expect(button(/^Start$/).disabled).toBe(true);
  });
});

describe('refresh DNS', () => {
  it('runs the refresh and says what happened', async () => {
    await mount(<RefreshDns notify={noop} />);
    await act(async () => button(/Refresh DNS names/).click());
    await settle();
    expect(calls.some((c) => c.method === 'POST' && c.url === '/v1/network/refresh-dns')).toBe(true);
    expect(host.textContent).toContain('1 DNS-based policy was refreshed.');
  });
});
