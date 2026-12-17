// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, "Security and access": what was measured at boot, the guard policy, and on a Mac guest the console sign-in, the
// outbound policy of the userspace gateway, the host attestation and USB devices. Passwords are typed once and never shown again.
import { useState } from 'react';
import { Usb } from 'lucide-react';
import { Card, Field, Hint, KV, Pill, Segmented, api, usePoll, type Vm } from '@fluxvm/ui-core';
import { flatten } from '../lib/generic';
import { type SigninMode, type UsbPhysical, type UsernetDraft, EMPTY_USERNET, SIGNIN_MODES, evidenceRows, setSigninBody, signinBody, signinPasswordProblem, usbLabel, usernetBody, usernetProblem } from '../lib/machineTools';
import { AdminButton, Confirm, ErrLine, RoleNote, useTool } from './ToolKit';
import type { ToolProps } from './MachinePower';

interface Guard { configured?: boolean; kernel_policy_present?: boolean; expired_packs?: string[]; state?: Record<string, unknown> | null }

function Evidence({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const ev = usePoll(async () => await api.get<Record<string, unknown>>(`/v1/vms/${vm.id}/attest`).catch((e: Error) => ({ __error: e.message })), 60000, [vm.id]);
  const [released, setReleased] = useState<{ released: boolean; reason: string } | null>(null);
  const e = ev.data as (Record<string, unknown> & { __error?: string }) | null;
  const rows = e && !e.__error ? evidenceRows(e) : [];
  return (
    <Card title="Boot evidence and secret release" action={<Hint text="What the host measured when this machine started (firmware, kernel, image, secure boot, virtual TPM), and a dry run of releasing a secret to it: the secret is only handed over when that evidence matches the machine's measurement policy." label="What is this?" />}>
      {ev.loading && !e ? <p className="fx-muted">Loading…</p> : e?.__error ? <p className="fx-muted">No evidence on record: {e.__error}</p> : rows.length ? <KV rows={rows.map(([k, v]) => [k, <span className={v.length > 30 ? 'fx-mono' : undefined} style={{ wordBreak: 'break-all' }}>{v}</span>])} /> : <p className="fx-muted">The daemon holds no evidence for this machine.</p>}
      {Array.isArray(e?.notes) && (e?.notes as string[]).length ? <ul>{(e?.notes as string[]).map((n) => <li key={n} className="fx-muted">{n}</li>)}</ul> : null}
      <AdminButton admin={admin} busy={t.busy === 'rel'} onClick={() => t.run('rel', async () => { const r = await api.post<{ released: boolean; reason: string }>(`/v1/vms/${vm.id}/secrets/release`); setReleased({ released: r.released, reason: r.reason }); })}>Test secret release</AdminButton>
      <ErrLine text={t.err} />
      {released ? <p role="status"><Pill tone={released.released ? 'ok' : 'warn'}>{released.released ? 'would be released' : 'would be withheld'}</Pill> {released.reason} <span className="fx-muted">(The test secret itself is not shown.)</span></p> : null}
    </Card>
  );
}

function GuardCard({ vm }: { vm: Vm }) {
  const g = usePoll(async () => await api.get<Guard>(`/v1/vms/${vm.id}/guard`).catch((e: Error) => ({ __error: e.message }) as Guard & { __error: string }), 30000, [vm.id]);
  const d = g.data as (Guard & { __error?: string }) | null;
  return (
    <Card title="Guard policy" action={<Hint text="VMM Guard is the host's kernel-level policy for this machine: which programs it may run and which virtual patches are loaded. Studio shows it; applying rule packs needs root on the host, so it is the fluxvm-guard command there." label="What is the guard?" />}>
      {g.loading && !d ? <p className="fx-muted">Loading…</p> : d?.__error ? <p className="fx-muted">Not available: {d.__error}</p> : d ? (
        <>
          <KV rows={[['Configured', d.configured ? <Pill tone="ok">yes</Pill> : <Pill tone="idle">no</Pill>], ['Kernel policy loaded', d.kernel_policy_present ? 'yes' : 'no'], ['Expired rule packs', d.expired_packs?.length ? <span className="fx-error">{d.expired_packs.join(', ')}</span> : 'none']]} />
          {d.expired_packs?.length ? <p className="fx-note">Expired packs stay loaded until the policy is re-applied on the host without them.</p> : null}
          {d.state ? <KV rows={flatten(d.state)} /> : null}
        </>
      ) : null}
    </Card>
  );
}

function Signin({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const st = usePoll(async () => await api.get<{ configured: boolean; username?: string }>(`/v1/vms/${vm.id}/signin`).catch(() => null), 15000, [vm.id]);
  const [user, setUser] = useState('');
  const [pw, setPw] = useState('');
  const [mode, setMode] = useState<SigninMode>('password');
  const [submit, setSubmit] = useState(true);
  const [ask, setAsk] = useState<'type' | 'forget' | null>(null);
  const problem = signinPasswordProblem(pw);
  const s = st.data;
  const info = SIGNIN_MODES.find((m) => m.value === mode);
  return (
    <Card title="Console sign-in" action={<Hint text="Stores a login for the guest on this host (never shown again), then types it into the guest's login screen for you. For macOS guests whose screen you cannot ssh into yet." label="What is this?" />}>
      <KV rows={[['Stored login', s ? (s.configured ? <>{s.username ? <span className="fx-mono">{s.username}</span> : 'password only'} <Pill tone="ok">saved</Pill></> : 'none') : <span className="fx-muted">unknown</span>]]} />
      <div className="fx-grid cols-2" style={{ marginTop: 12 }}>
        <Field label="User name" hint="Optional.">{(i) => <input id={i} className="fx-input fx-mono" value={user} onChange={(e) => setUser(e.target.value)} autoComplete="off" />}</Field>
        <Field label="Password">{(i) => <input id={i} className="fx-input fx-mono" type="password" value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="new-password" />}</Field>
      </div>
      {pw === '' ? null : problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <div className="fx-actions">
        <AdminButton admin={admin} variant="primary" busy={t.busy === 'save'} disabled={!!problem} why={problem || 'Enter the password to store.'} onClick={() => t.run('save', () => api.put(`/v1/vms/${vm.id}/signin`, setSigninBody(user, pw)), 'Login stored', async () => { setPw(''); await st.refresh(); })}>{s?.configured ? 'Replace the stored login' : 'Store login'}</AdminButton>
        <AdminButton admin={admin} variant="danger" disabled={!s?.configured} why="Nothing is stored." onClick={() => { t.clear(); setAsk('forget'); }}>Forget it</AdminButton>
      </div>
      <h3 className="fx-subhead">Type it into the guest</h3>
      <Segmented label="How the login screen asks" value={mode} onChange={setMode} options={SIGNIN_MODES.map((m) => ({ value: m.value, label: m.label }))} />
      <p className="fx-muted">{info?.help}</p>
      <label className="fx-check"><input type="checkbox" checked={submit} onChange={(e) => setSubmit(e.target.checked)} /> Press Return afterwards</label>
      <AdminButton admin={admin} busy={t.busy === 'type'} disabled={!s?.configured || vm.status !== 'running'} why={!s?.configured ? 'Store a login first.' : 'The machine must be running.'} onClick={() => { t.clear(); setAsk('type'); }}>Type the login…</AdminButton>
      <ErrLine text={ask ? '' : t.err} />
      <Confirm open={ask === 'type'} title="Type the stored login" verb="Type it" busy={t.busy === 'type'} error={t.err} onClose={() => setAsk(null)} onConfirm={() => t.run('type', () => api.post(`/v1/vms/${vm.id}/signin`, signinBody(mode, submit)), 'Typed into the guest', async () => setAsk(null))}>
        <p>Send the stored password to the screen of <b>{vm.name}</b> as keystrokes. Whatever has focus there receives it, so check that the login screen is showing.</p>
      </Confirm>
      <Confirm open={ask === 'forget'} title="Forget the stored login" verb="Forget" danger busy={t.busy === 'forget'} error={t.err} onClose={() => setAsk(null)} onConfirm={() => t.run('forget', () => api.del(`/v1/vms/${vm.id}/signin`), 'Stored login removed', async () => { setAsk(null); await st.refresh(); })}>
        <p>Remove the stored login of <b>{vm.name}</b> from this host. The guest's own password is not changed.</p>
      </Confirm>
    </Card>
  );
}

const lines = (v: unknown): string => (Array.isArray(v) && v.length ? v.join(', ') : 'none');
function Usernet({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const pol = usePoll(async () => await api.get<Record<string, unknown>>(`/v1/vms/${vm.id}/usernet/policy`).catch((e: Error) => ({ __error: e.message })), 15000, [vm.id]);
  const [d, setD] = useState<UsernetDraft>(EMPTY_USERNET);
  const p = pol.data as (Record<string, unknown> & { __error?: string }) | null;
  const problem = usernetProblem(d);
  const up = (k: keyof UsernetDraft) => (e: React.ChangeEvent<HTMLInputElement>) => setD({ ...d, [k]: e.target.value });
  return (
    <Card title="Outbound policy (userspace gateway)" action={<Hint text="Rules of the gateway a Mac guest's traffic goes through: which networks, ports and DNS names it may reach. A list you fill in replaces the current one; leave a field empty to keep it." label="How do these rules combine?" />}>
      {pol.loading && !p ? <p className="fx-muted">Loading…</p> : p?.__error ? <p className="fx-muted">This machine has no userspace gateway: {p.__error}</p> : p ? (
        <>
          <KV rows={[['Allowed networks', lines(p.allow_cidrs)], ['Denied networks', lines(p.deny_cidrs)], ['Allowed ports', lines(p.allow_ports)], ['Denied ports', lines(p.deny_ports)], ['Allowed DNS names', lines(p.dns_allow)], ['Denied DNS names', lines(p.dns_deny)], ['Private networks', p.allow_private === true ? 'allowed' : p.allow_private === false ? 'blocked' : '—']]} />
          <div className="fx-grid cols-2" style={{ marginTop: 12 }}>
            <Field label="Allow networks" hint="CIDRs, separated by spaces or commas.">{(i) => <input id={i} className="fx-input fx-mono" value={d.allowCidrs} onChange={up('allowCidrs')} placeholder="10.0.0.0/8" />}</Field>
            <Field label="Deny networks">{(i) => <input id={i} className="fx-input fx-mono" value={d.denyCidrs} onChange={up('denyCidrs')} />}</Field>
            <Field label="Allow ports">{(i) => <input id={i} className="fx-input fx-mono" value={d.allowPorts} onChange={up('allowPorts')} placeholder="443 80" />}</Field>
            <Field label="Deny ports">{(i) => <input id={i} className="fx-input fx-mono" value={d.denyPorts} onChange={up('denyPorts')} />}</Field>
            <Field label="Allow DNS names">{(i) => <input id={i} className="fx-input fx-mono" value={d.dnsAllow} onChange={up('dnsAllow')} placeholder="github.com" />}</Field>
            <Field label="Deny DNS names">{(i) => <input id={i} className="fx-input fx-mono" value={d.dnsDeny} onChange={up('dnsDeny')} />}</Field>
          </div>
          <Field label="Private networks">{() => <Segmented label="Private networks" value={d.allowPrivate} onChange={(allowPrivate) => setD({ ...d, allowPrivate })} options={[{ value: 'keep', label: 'Keep' }, { value: 'yes', label: 'Allow' }, { value: 'no', label: 'Block' }]} />}</Field>
          {problem && Object.entries(d).some(([k, v]) => (k === 'allowPrivate' ? v !== 'keep' : String(v).trim())) ? <p className="fx-error" role="alert">{problem}</p> : null}
          <AdminButton admin={admin} variant="primary" busy={t.busy === 'un'} disabled={!!problem} why={problem} onClick={() => t.run('un', () => api.put(`/v1/vms/${vm.id}/usernet/policy`, usernetBody(d)), 'Outbound policy updated', async () => { setD(EMPTY_USERNET); await pol.refresh(); })}>Apply</AdminButton>
          <ErrLine text={t.err} />
        </>
      ) : null}
    </Card>
  );
}

function UsbCard({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const on = vm.status === 'running';
  const attached = usePoll(async () => (on ? (await api.get<{ items: Record<string, unknown>[] }>(`/v1/vms/${vm.id}/vz/usb`).catch(() => null))?.items ?? null : null), 10000, [vm.id, vm.status]);
  const host = usePoll(async () => (on ? (await api.get<{ items: UsbPhysical[] }>(`/v1/vms/${vm.id}/vz/usb/physical`).catch(() => null))?.items ?? null : null), 10000, [vm.id, vm.status]);
  const [pick, setPick] = useState<UsbPhysical | null>(null);
  return (
    <Card title="USB devices" action={<Hint text="Passes a USB accessory plugged into the Mac through to this guest. The guest then owns it until it is unplugged or the machine stops." label="What does passthrough do?" />}>
      {!on ? <p className="fx-muted">Start the machine to attach USB devices.</p> : (
        <>
          <h3 className="fx-subhead">In the guest</h3>
          {attached.data?.length ? <ul className="fx-feed">{attached.data.map((u, i) => <li key={i}><Usb size={14} /><span className="fx-mono">{JSON.stringify(u).slice(0, 120)}</span></li>)}</ul> : <p className="fx-muted">{attached.loading ? 'Loading…' : 'No USB device is attached to this guest.'}</p>}
          <h3 className="fx-subhead">On this Mac</h3>
          {host.data?.length ? <ul className="fx-feed">{host.data.map((u) => <li key={u.registry_id}><b>{usbLabel(u)}</b><span className="fx-mono fx-muted">{u.registry_id}</span><AdminButton admin={admin} size="sm" onClick={() => { t.clear(); setPick(u); }}>Attach…</AdminButton></li>)}</ul> : <p className="fx-muted">{host.loading ? 'Loading…' : 'No attachable USB device on this Mac.'}</p>}
        </>
      )}
      <ErrLine text={pick ? '' : t.err} />
      <Confirm open={!!pick} title="Attach a USB device" verb="Attach" busy={t.busy === 'usb'} error={t.err} onClose={() => setPick(null)} onConfirm={() => pick && t.run('usb', () => api.post(`/v1/vms/${vm.id}/vz/usb/physical`, { registry_id: Number(pick.registry_id) }), 'Device attached', async () => { setPick(null); await Promise.all([attached.refresh(), host.refresh()]); })}>
        <p>Hand <b>{pick ? usbLabel(pick) : ''}</b> to <b>{vm.name}</b>. The Mac stops using it until it is released.</p>
      </Confirm>
    </Card>
  );
}

function Attestation({ vm }: { vm: Vm }) {
  const a = usePoll(async () => await api.get<Record<string, unknown>>(`/v1/vms/${vm.id}/vz/attestation`).catch((e: Error) => ({ __error: e.message })), 60000, [vm.id]);
  const d = a.data as (Record<string, unknown> & { __error?: string }) | null;
  return (
    <Card title="Host attestation" action={<Hint text="A signed statement from the Mac about this guest and its configuration. Verify the signature outside Studio, with fluxctl, before trusting it." label="What is this?" />}>
      {a.loading && !d ? <p className="fx-muted">Loading…</p> : d?.__error ? <p className="fx-muted">Not available: {d.__error}</p> : d ? (
        <>
          <KV rows={flatten(d).map(([k, v]) => [k, <span style={{ wordBreak: 'break-all' }}>{v}</span>])} />
          <p className="fx-muted" style={{ marginBottom: 0 }}>Studio shows the document but does not verify the signature.</p>
        </>
      ) : null}
    </Card>
  );
}

export function SecurityTab(p: ToolProps) {
  const vz = p.vm.backend === 'vz';
  return (
    <div className="fx-grid">
      <RoleNote admin={p.admin} />
      <Evidence {...p} />
      {!vz ? <GuardCard vm={p.vm} /> : null}
      {vz ? <Signin {...p} /> : null}
      {vz ? <Usernet {...p} /> : null}
      {vz ? <UsbCard {...p} /> : null}
      {vz ? <Attestation vm={p.vm} /> : null}
      <p className="fx-muted">Outbound rules of a Linux machine are on the Network tab. A live shell or the screen is on <a href={`#/machines/${p.vm.id}`}>the full machine page</a>.</p>
    </div>
  );
}
