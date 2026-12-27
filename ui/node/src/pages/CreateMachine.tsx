// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useEffect, useMemo, useState } from 'react';
import { ArrowLeft, ArrowRight, Plus, Trash2 } from 'lucide-react';
import { Button, Field, Segmented, Sheet, Steps, api, fmtMiB, navigate, type Vm } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { NO_HOST_LIMITS, sizeLimitProblem, useSizeLimits, type Limits } from '../lib/sizeLimits';

interface CatalogEntry {
  name: string;
  distro?: string | null;
  version?: string | null;
}
type NetMode = 'user' | 'none' | 'tap';
interface Fwd {
  host_port: string;
  guest_port: string;
}

/** Catalog entries first, then the built-in images whose names the catalog does not take. */
export const imageChoices = (catalog: CatalogEntry[], builtins: string[]): { name: string; label: string }[] => [
  ...catalog.map((c) => ({ name: c.name, label: c.distro ? `${c.name} — ${c.distro}${c.version ? ' ' + c.version : ''}` : c.name })),
  ...builtins.filter((b) => !catalog.some((c) => c.name === b)).map((b) => ({ name: b, label: `${b} — built-in` })),
];

export const SIZES = [
  { id: 'small', label: 'Small', vcpus: 1, memory_mib: 1024, disk: 10 },
  { id: 'medium', label: 'Medium', vcpus: 2, memory_mib: 4096, disk: 20 },
  { id: 'large', label: 'Large', vcpus: 4, memory_mib: 8192, disk: 40 },
  { id: 'xl', label: 'X-Large', vcpus: 8, memory_mib: 16384, disk: 80 },
] as const;

const NAME_RE = /^[a-zA-Z0-9][a-zA-Z0-9._-]{0,62}$/;

export interface Draft {
  name: string;
  image: string;
  size: string;
  vcpus: number;
  memory_mib: number;
  disk: number;
  net: NetMode;
  forwards: Fwd[];
  /** Linux hosts: let other machines reach the forwards, which otherwise listen on 127.0.0.1. */
  openForwards: boolean;
  bridge: string;
  hostname: string;
  user: string;
  ssh: string;
  mac: MacOptions;
}

export interface MacOptions {
  secureBoot: boolean;
  rosetta: boolean;
  nested: boolean;
  microphone: boolean;
  customVirtio: boolean;
  asifOverlay: boolean;
}

export const noMacOptions = (): MacOptions => ({ secureBoot: false, rosetta: false, nested: false, microphone: false, customVirtio: false, asifOverlay: false });

/** What `GET /v1/host/apple` says about this Mac; the route fails on other hosts. */
export interface MacHost {
  efiSecureBoot?: boolean;
  customVirtio?: boolean;
  nestedVirtualization?: boolean;
  rosetta?: string;
}

const MAC_CHOICES: { key: keyof MacOptions; label: string; hint: string; offered: (h: MacHost) => boolean }[] = [
  { key: 'rosetta', label: 'Run x86-64 Linux programs (Rosetta)', hint: 'Set up inside the guest at first boot, with translation caching.', offered: (h) => h.rosetta === 'installed' },
  { key: 'secureBoot', label: 'EFI Secure Boot', hint: 'Default keys; the image must be signed (stock Debian is).', offered: (h) => h.efiSecureBoot === true },
  { key: 'nested', label: 'Nested virtualization', hint: 'Lets the guest run its own VMs.', offered: (h) => h.nestedVirtualization === true },
  { key: 'asifOverlay', label: 'Sparse write overlay', hint: 'Guest writes go to a separate ASIF file.', offered: (h) => h.efiSecureBoot === true },
  { key: 'customVirtio', label: 'virtio-flux device', hint: 'Needs the guest driver from guest/virtio-flux.', offered: (h) => h.customVirtio === true },
  { key: 'microphone', label: 'Share the microphone', hint: 'macOS asks for permission.', offered: () => true },
];

/** The choices this Mac can actually honour. */
export const macChoices = (host: MacHost) => MAC_CHOICES.filter((c) => c.offered(host));

export const emptyDraft = (): Draft => ({ name: '', image: '', size: 'medium', vcpus: 2, memory_mib: 4096, disk: 20, net: 'user', forwards: [], openForwards: false, bridge: '', hostname: '', user: '', ssh: '', mac: noMacOptions() });

/** A machine name as a DNS label, as the daemon makes one. */
export const dnsLabel = (name: string): string => name.toLowerCase().replace(/[^a-z0-9]/g, '-').slice(0, 63).replace(/^-+|-+$/g, '') || 'fluxvm';

/** Maps the wizard state to the `POST /v1/vms` body. Pure so it can be unit-tested. */
export function buildRequest(d: Draft): Record<string, unknown> {
  const req: Record<string, unknown> = { name: d.name.trim(), backend: 'auto', image: d.image.trim(), vcpus: d.vcpus, memory_mib: d.memory_mib, disk_size_gib: d.disk };
  if (d.net === 'none') req.network = { mode: 'none' };
  else if (d.net === 'tap') req.network = { mode: 'tap', ...(d.bridge.trim() ? { bridge: d.bridge.trim() } : {}) };
  else
    req.network = {
      mode: 'user',
      forwards: d.forwards.filter((f) => f.host_port && f.guest_port).map((f) => ({ host_port: Number(f.host_port), guest_port: Number(f.guest_port), protocol: 'tcp', host_addr: d.openForwards ? '0.0.0.0' : '127.0.0.1' })),
    };
  const keys = d.ssh.split('\n').map((k) => k.trim()).filter(Boolean);
  if (d.hostname.trim() || d.user.trim() || keys.length) {
    // The daemon names a built-in image's guest after the machine only when it gets no cloud-init at all, so say it here.
    req.cloud_init = { hostname: d.hostname.trim() || dnsLabel(d.name.trim()), ...(d.user.trim() ? { user: d.user.trim() } : {}), ssh_authorized_keys: keys };
  }
  const m = d.mac;
  if (Object.values(m).some(Boolean)) {
    req.backend = 'vz';
    if (m.secureBoot) req.secure_boot = true;
    const apple = {
      ...(m.rosetta ? { rosetta: true } : {}),
      ...(m.nested ? { nested_virtualization: true } : {}),
      ...(m.microphone ? { microphone: true } : {}),
      ...(m.customVirtio ? { custom_virtio: true } : {}),
      ...(m.asifOverlay ? { asif_overlay: true } : {}),
    };
    if (Object.keys(apple).length) req.apple = apple;
  }
  return req;
}

/** What a stock built-in image still lacks for you to log in; empty when nothing, or for any other image. */
export function loginGaps(d: Draft, builtins: string[], mac: boolean): string[] {
  if (!builtins.includes(d.image.trim())) return [];
  const gaps: string[] = [];
  if (!d.ssh.trim()) gaps.push('Without an SSH public key you cannot log in: this image has no password. Add one under Network (the contents of ~/.ssh/id_ed25519.pub).');
  if (!mac && d.net === 'user' && !d.forwards.some((f) => Number(f.guest_port) === 22 && f.host_port)) gaps.push('To reach SSH over NAT on this host, add a port forward to guest port 22.');
  return gaps;
}

export function validate(d: Draft, step: number, limits: Limits = NO_HOST_LIMITS): string {
  if (step === 0) {
    if (!NAME_RE.test(d.name.trim())) return 'Name: letters, digits, dot, dash or underscore (up to 63).';
    if (!d.image.trim()) return 'Pick an image or enter a path.';
  }
  if (step === 1) {
    if (d.vcpus < 1 || d.memory_mib < 256 || d.disk < 1) return 'Size must be at least 1 vCPU, 256 MiB and 1 GiB.';
    if (![d.vcpus, d.memory_mib, d.disk].every(Number.isInteger)) return 'Size must be whole numbers.';
    return sizeLimitProblem(d, limits);
  }
  if (step === 2 && d.net === 'user') {
    for (const f of d.forwards) {
      const h = Number(f.host_port);
      const g = Number(f.guest_port);
      if (!(h >= 1 && h <= 65535 && g >= 1 && g <= 65535)) return 'Port forwards need ports between 1 and 65535.';
    }
  }
  return '';
}

const STEPS = ['Image', 'Size', 'Network', 'Review'];

export function CreateMachine({ open, onClose, notify, onCreated }: { open: boolean; onClose: () => void; notify: Notify; onCreated: () => void }) {
  const [d, setD] = useState<Draft>(emptyDraft);
  const [step, setStep] = useState(0);
  const [catalog, setCatalog] = useState<CatalogEntry[]>([]);
  const [builtins, setBuiltins] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState('');
  const [host, setHost] = useState<MacHost | null>(null);
  useEffect(() => {
    if (!open) return;
    setD(emptyDraft());
    setStep(0);
    setErr('');
    api.get<MacHost>('/v1/host/apple').then(setHost).catch(() => setHost(null));
    api.get<{ items: CatalogEntry[] }>('/v1/images/catalog').then((r) => setCatalog(r.items ?? [])).catch(() => setCatalog([]));
    api.get<{ builtin?: string[] }>('/v1/host/images').then((r) => setBuiltins(r.builtin ?? [])).catch(() => setBuiltins([]));
  }, [open]);
  const set = <K extends keyof Draft>(k: K, v: Draft[K]) => setD((x) => ({ ...x, [k]: v }));
  const body = useMemo(() => buildRequest(d), [d]);
  const limits = useSizeLimits(!!host);
  const problem = validate(d, step, limits);
  const choices = useMemo(() => imageChoices(catalog, builtins), [catalog, builtins]);
  const gaps = loginGaps(d, builtins, !!host);
  const gapNote = gaps.map((g) => <p key={g} className="fx-error" role="status" style={{ marginTop: 12 }}>{g}</p>);
  // Don't greet an untouched form with an error: show it once the user has started filling it in.
  const showProblem = !!problem && (step > 0 || !!d.name || !!d.image);

  const submit = async () => {
    setBusy(true);
    setErr('');
    try {
      const vm = await api.post<Vm>('/v1/vms', body);
      notify(`${d.name} is being created`);
      onCreated();
      onClose();
      if (vm?.id) navigate(`/machines/${vm.id}`);
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Sheet open={open} title="New machine" onClose={onClose}>
      <Steps steps={STEPS} index={step} />
      {step === 0 && (
        <>
          <Field label="Name" hint="Used for the VM, and as the hostname of a built-in image.">{(id) => <input id={id} className="fx-input" autoFocus value={d.name} onChange={(e) => set('name', e.target.value)} placeholder="web-01" />}</Field>
          <Field label="Image" hint={choices.length ? 'Pick a built-in or catalog image, or type a path. A built-in image is downloaded on first use.' : 'No catalog entries found — enter an image path or alias.'}>
            {(id) => (
              <>
                {choices.length ? (
                  <select id={id} className="fx-input" value={choices.some((c) => c.name === d.image) ? d.image : ''} onChange={(e) => set('image', e.target.value)}>
                    <option value="">Choose an image…</option>
                    {choices.map((c) => <option key={c.name} value={c.name}>{c.label}</option>)}
                  </select>
                ) : null}
                <input className="fx-input" style={{ marginTop: choices.length ? 8 : 0 }} value={d.image} onChange={(e) => set('image', e.target.value)} placeholder={host ? 'debian-13 or /Users/you/images/disk.raw' : 'ubuntu-24.04 or /var/lib/fluxvm/images/base.qcow2'} />
              </>
            )}
          </Field>
        </>
      )}
      {step === 1 && (
        <>
          <div className="fx-presets">
            {SIZES.map((s) => (
              <button key={s.id} className="fx-preset" aria-pressed={d.size === s.id} onClick={() => setD((x) => ({ ...x, size: s.id, vcpus: s.vcpus, memory_mib: s.memory_mib, disk: s.disk }))}>
                <b>{s.label}</b>
                <small>{s.vcpus} vCPU · {fmtMiB(s.memory_mib)} · {s.disk} GiB</small>
              </button>
            ))}
          </div>
          <Field label="vCPUs">{(id) => <input id={id} className="fx-input" type="number" min={1} max={limits.vcpus} value={d.vcpus} onChange={(e) => setD((x) => ({ ...x, size: 'custom', vcpus: Number(e.target.value) }))} />}</Field>
          <Field label="Memory (MiB)">{(id) => <input id={id} className="fx-input" type="number" min={256} max={limits.memoryMib} step={256} value={d.memory_mib} onChange={(e) => setD((x) => ({ ...x, size: 'custom', memory_mib: Number(e.target.value) }))} />}</Field>
          <Field label="Disk (GiB)">{(id) => <input id={id} className="fx-input" type="number" min={1} max={limits.diskGib} value={d.disk} onChange={(e) => setD((x) => ({ ...x, size: 'custom', disk: Number(e.target.value) }))} />}</Field>
          {host && (
            <fieldset style={{ border: 0, padding: 0, margin: '14px 0 0', display: 'grid', gap: 8 }}>
              <legend><b>Mac features</b> <span className="fx-muted">(Linux guest; optional)</span></legend>
              {macChoices(host).map((c) => (
                <label key={c.key} style={{ display: 'flex', gap: 8, alignItems: 'baseline' }}>
                  <input type="checkbox" checked={d.mac[c.key]} onChange={(e) => set('mac', { ...d.mac, [c.key]: e.target.checked })} />
                  <span>{c.label}<br /><small className="fx-muted">{c.hint}</small></span>
                </label>
              ))}
            </fieldset>
          )}
        </>
      )}
      {step === 2 && (
        <>
          <Field label="Networking">
            {() => (
              <Segmented label="Network mode" value={d.net} onChange={(v) => set('net', v)} options={[{ value: 'user', label: 'NAT (user-mode)' }, { value: 'tap', label: 'Bridged' }, { value: 'none', label: 'None' }]} />
            )}
          </Field>
          {d.net === 'user' && (
            <Field label="Port forwards" hint="Publish guest ports on the host, on 127.0.0.1 only unless you open them below. Outbound access is governed by the egress policy.">
              {() => (
                <div style={{ display: 'grid', gap: 8 }}>
                  {d.forwards.map((f, i) => (
                    <div key={i} style={{ display: 'flex', gap: 8 }}>
                      <input className="fx-input" aria-label="Host port" placeholder="host 8080" value={f.host_port} onChange={(e) => set('forwards', d.forwards.map((x, j) => (j === i ? { ...x, host_port: e.target.value } : x)))} />
                      <input className="fx-input" aria-label="Guest port" placeholder="guest 80" value={f.guest_port} onChange={(e) => set('forwards', d.forwards.map((x, j) => (j === i ? { ...x, guest_port: e.target.value } : x)))} />
                      <Button size="sm" variant="ghost" aria-label="Remove forward" onClick={() => set('forwards', d.forwards.filter((_, j) => j !== i))}><Trash2 size={14} /></Button>
                    </div>
                  ))}
                  <div><Button size="sm" onClick={() => set('forwards', [...d.forwards, { host_port: '', guest_port: '' }])}><Plus size={14} />Add forward</Button></div>
                  {!host && d.forwards.length > 0 && (
                    <label style={{ display: 'flex', gap: 8, alignItems: 'baseline' }}>
                      <input type="checkbox" checked={d.openForwards} onChange={(e) => set('openForwards', e.target.checked)} />
                      <span>Let other machines reach these ports<br /><small className="fx-muted">Listens on every interface (0.0.0.0). The guest's egress policy can still keep callers out.</small></span>
                    </label>
                  )}
                </div>
              )}
            </Field>
          )}
          {d.net === 'tap' && <Field label="Bridge" hint="Leave empty for the daemon's default bridge.">{(id) => <input id={id} className="fx-input" value={d.bridge} onChange={(e) => set('bridge', e.target.value)} placeholder="br0" />}</Field>}
          <Field label="Hostname" hint="Optional cloud-init.">{(id) => <input id={id} className="fx-input" value={d.hostname} onChange={(e) => set('hostname', e.target.value)} />}</Field>
          <Field label="User">{(id) => <input id={id} className="fx-input" value={d.user} onChange={(e) => set('user', e.target.value)} placeholder="ubuntu" />}</Field>
          <Field label="SSH public keys" hint="One per line.">{(id) => <textarea id={id} className="fx-input" value={d.ssh} onChange={(e) => set('ssh', e.target.value)} />}</Field>
          {gapNote}
        </>
      )}
      {step === 3 && (
        <>
          <p className="fx-muted">This is exactly what will be sent to <code>POST /v1/vms</code>.</p>
          <pre className="fx-code">{JSON.stringify(body, null, 2)}</pre>
          {gapNote}
        </>
      )}
      {(showProblem && step < 3) || err ? <div className="fx-error" role="alert" style={{ marginTop: 12 }}>{err || problem}</div> : null}
      <div className="fx-actions" style={{ marginTop: 22, justifyContent: 'space-between' }}>
        <Button variant="ghost" disabled={step === 0} onClick={() => setStep(step - 1)}><ArrowLeft size={14} />Back</Button>
        {step < 3 ? (
          <Button variant="primary" disabled={!!problem} onClick={() => setStep(step + 1)}>Next<ArrowRight size={14} /></Button>
        ) : (
          <Button variant="primary" busy={busy} onClick={submit}>Create machine</Button>
        )}
      </div>
    </Sheet>
  );
}
