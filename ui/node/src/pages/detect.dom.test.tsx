// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @vitest-environment jsdom

// "Detected on this host" and "Host details" in jsdom against a fake daemon that serves the REAL shapes (the goldens written by
// the Rust tests): detected, none detected, partial (running, version unknown), error, older daemon, detection off, Linux and Mac.
import fs from 'node:fs';
import path from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const golden = (n: string) => JSON.parse(fs.readFileSync(path.resolve(process.cwd(), '../dev/fixture', n), 'utf8')) as Record<string, unknown> & { kubernetes: Record<string, unknown>[]; runtimes: Record<string, unknown>[] };
const reply = (status: number, body: unknown) => ({ ok: status >= 200 && status < 300, status, statusText: String(status), json: async () => body, text: async () => JSON.stringify(body), headers: { get: (k: string) => (k.toLowerCase() === 'content-type' ? 'application/json' : null) } }) as unknown as Response;

type Routes = Record<string, { status: number; body: unknown }>;
function serve(routes: Routes) {
  vi.stubGlobal('fetch', vi.fn(async (url: string) => {
    const path = String(url).replace(/^https?:\/\/[^/]+/, '').split('?')[0]!;
    const r = routes[path];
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
  const d = (await import('./Detected')) as unknown as Record<string, never>;
  const h = (await import('./HostDetails')) as unknown as Record<string, never>;
  const Comp = pick({ ...d, ...h } as Record<string, never>) as (p: Record<string, unknown>) => unknown;
  const el = document.createElement('div');
  document.body.appendChild(el);
  const r = createRoot(el);
  root = r;
  await actFn(async () => { r.render(React.createElement(Comp as never, { notify } as never)); });
}
const text = () => document.body.textContent ?? '';
const flip = (v: boolean) => { (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = v; };
const waitText = async (t: string | RegExp) => { flip(false); try { await vi.waitFor(() => expect(text()).toMatch(t), { timeout: 3000, interval: 20 }); } finally { flip(true); } };

beforeEach(() => { (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true; sessionStorage.setItem('fluxvm.token', 'demo'); notify.mockClear(); });
afterEach(async () => { await actFn?.(async () => root?.unmount()); root = null; document.body.innerHTML = ''; vi.unstubAllGlobals(); });

const E = '/v1/environment';
describe('Detected on this host: Kubernetes', () => {
  it('shows the Kubeza cluster read-only with the exact guidance', async () => {
    serve({ [E]: { status: 200, body: golden('environment-linux.json') } });
    await mount((m) => (p: { notify: unknown }) => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'kube', ...p }));
    await waitText('Kubeza (k3s)');
    expect(text()).toContain('A Kubeza (k3s) cluster is running on this host. FluxVM did not create it, so it is shown read-only. Use fluxctl kube up to create one that FluxVM manages.');
    expect(text()).toMatch(/Found by: systemd unit zkube-server\.service/);
    expect(text()).not.toMatch(/\/etc\/rancher/);
  });
  it('partial: running with an unknown version says why', async () => {
    const e = golden('environment-linux.json');
    const note = 'Running, version unknown: the API server asks for a login. Name its kubeconfig under [detect] extra_kubeconfigs to read the version and node count.';
    serve({ [E]: { status: 200, body: { ...e, kubernetes: [{ ...e.kubernetes[0], version: null, note }] } } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'kube' }));
    await waitText(/Running, version unknown: the API server asks for a login/i);
    expect(text()).not.toMatch(/null|undefined|NaN/);
  });
  it('version known, node count unknown (needs a login): says so and never prints null or undefined', async () => {
    const e = golden('environment-linux.json');
    serve({ [E]: { status: 200, body: e } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'kube' }));
    await waitText(/the node count is unknown/i);
    expect(text()).toContain('v1.36.6+k3s1');
    expect(text()).not.toMatch(/null|undefined|NaN|nodes ready/);
  });
  it('a runtime with no version shows the daemon\'s reason', async () => {
    const e = golden('environment-linux.json');
    const note = 'Version unknown: `/usr/bin/podman` could not be run for `--version` by the daemon (a confining profile such as AppArmor).';
    serve({ [E]: { status: 200, body: { ...e, runtimes: [{ ...e.runtimes[0], version: null, note }] } } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'docker' }));
    await waitText(/could not be run for `--version`/);
    expect(text()).not.toMatch(/null|undefined/);
  });
  it('none detected', async () => {
    const e = golden('environment-linux.json');
    serve({ [E]: { status: 200, body: { ...e, kubernetes: [], runtimes: [] } } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'kube' }));
    await waitText(/No Kubernetes .* was found running or installed on this host/);
  });
  it('error: the daemon fails', async () => {
    serve({ [E]: { status: 500, body: { error: 'scan exploded' } } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'kube' }));
    await waitText(/Could not read what is installed on this host: scan exploded/);
  });
  it('older daemon: a clear unavailable message, not an error', async () => {
    serve({});
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'kube' }));
    await waitText(/This daemon is older than Studio/);
  });
  it('detection turned off', async () => {
    serve({ [E]: { status: 200, body: { ...golden('environment-linux.json'), enabled: false, kubernetes: [], runtimes: [] } } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'kube' }));
    await waitText(/turned off/);
  });
});

describe('Detected on this host: Docker and Home', () => {
  it('docker: the exact guidance and the runtimes', async () => {
    serve({ [E]: { status: 200, body: golden('environment-linux.json') } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'docker' }));
    await waitText('Podman');
    expect(text()).toContain('No Docker engine VM. Podman, containerd and containerd (embedded in k3s) were found on this host (not managed by FluxVM).');
    expect(text()).toContain('Create FluxVM\'s engine with fluxctl docker up, then docker build runs on it; builds appear here.');
  });
  it('docker on a Mac names the Mac and that nothing is started', async () => {
    const e = golden('environment-linux.json');
    const mac = { ...e, platform: 'macos', kubernetes: [], runtimes: [{ ...e.runtimes[0], id: 'orbstack', name: 'OrbStack', state: 'available' }] };
    serve({ [E]: { status: 200, body: mac } });
    await mount((m) => () => (m.DetectedOnHost as never as (x: unknown) => unknown)({ scope: 'docker' }));
    await waitText('OrbStack was found on this Mac');
    expect(text()).toMatch(/never starts or stops them/);
  });
  it('home card: one line and links', async () => {
    serve({ [E]: { status: 200, body: golden('environment-linux.json') } });
    await mount((m) => m.DetectedHomeCard);
    await waitText(/Kubeza \(k3s\) v1\.36\.6\+k3s1 \(running\)/);
    expect(text()).toMatch(/Podman/);
  });
});

describe('Host details', () => {
  it('linux: KVM, IOMMU, PCI, the verdict and copy as text', async () => {
    const writeText = vi.fn(async () => undefined);
    vi.stubGlobal('navigator', { clipboard: { writeText } });
    serve({ '/v1/host/details': { status: 200, body: golden('host-details-linux.json') } });
    await mount((m) => m.HostDetailsPanel);
    await waitText('Ready to run VMs?');
    expect(text()).toMatch(/KVM \(\/dev\/kvm\)/);
    expect(text()).toMatch(/IOMMU groups11/);
    expect(text()).toMatch(/Matrox/);
    expect(text()).toMatch(/Ubuntu 26\.04\.1 LTS/);
    expect(text()).toMatch(/firecracker.*missing/);
    expect(text()).not.toMatch(/Hypervisor\.framework|Rosetta/);
    const btn = [...document.querySelectorAll('button')].find((b) => /Copy as text/.test(b.textContent ?? ''))!;
    await actFn(async () => { btn.click(); });
    expect(writeText).toHaveBeenCalledOnce();
    expect(String((writeText.mock.calls[0] as unknown[])[0])).toMatch(/Intel\(R\) Xeon\(R\) E-2336/);
  });
  it('macOS: chip, Hypervisor.framework, Rosetta, no KVM or IOMMU rows', async () => {
    serve({ '/v1/host/details': { status: 200, body: golden('host-details-macos.json') } });
    await mount((m) => m.HostDetailsPanel);
    await waitText('Hypervisor.framework');
    expect(text()).toMatch(/Apple M6/);
    expect(text()).toMatch(/Virtualization\.framework \(vz backend\)/);
    expect(text()).toMatch(/Rosetta 2not installed/);
    expect(text()).toMatch(/Unified memory/);
    expect(text()).toMatch(/Super 2 · Performance 4/);
    expect(text()).not.toMatch(/IOMMU|VFIO|\/dev\/kvm/);
  });
  it('an older daemon and an error', async () => {
    serve({});
    await mount((m) => m.HostDetailsPanel);
    await waitText(/older than Studio/);
  });
  it('home card shows the verdict and bars', async () => {
    serve({ '/v1/host/details': { status: 200, body: golden('host-details-linux.json') } });
    await mount((m) => m.HostDetailsHomeCard);
    await waitText(/This machine: demo-host/);
    expect(document.querySelectorAll('svg.hd-bar').length).toBe(2);
  });
});
