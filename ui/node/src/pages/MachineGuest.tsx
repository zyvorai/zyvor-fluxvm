// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Machine drawer, "Guest tools": what the QEMU guest agent can do. The FluxVM agent's commands and files and the ssh keys card
// (GuestTab) come first; this adds the guest's own report, a command by path, the clock, a user's password, the Windows firewall
// and a filesystem freeze.
import { useState } from 'react';
import { Play, Snowflake } from 'lucide-react';
import { Button, Card, Field, Hint, KV, Pill, Segmented, api, fmtBytes, usePoll, type Vm } from '@fluxvm/ui-core';
import { type QgaExecDraft, firewallOpenBody, firewallProblem, fsStatusText, passwordBody, passwordProblem, qgaExecBody, qgaExecProblem, timeSyncBody } from '../lib/machineTools';
import { execTone, type ExecResult } from '../lib/exec';
import { GuestTab } from './GuestTab';
import { AdminButton, Confirm, ErrLine, RoleNote, useTool } from './ToolKit';
import type { ToolProps } from './MachinePower';

const qgaOn = (vm: Vm) => vm.request?.qga?.enabled === true;
const needs = (vm: Vm): string => (vm.status !== 'running' ? 'The machine must be running.' : !qgaOn(vm) ? 'The guest agent (qga) is not enabled for this machine. Enable it when creating the machine.' : '');

interface GuestInfo { os?: { 'pretty-name'?: string; name?: string; version?: string; 'kernel-release'?: string; machine?: string } | null; host_name?: string | null; time_ns?: number | null; users?: { user: string; login_time?: number }[]; filesystems?: { name: string; mountpoint: string; type: string; 'used-bytes'?: number | null; 'total-bytes'?: number | null }[]; vcpus?: unknown[]; errors?: Record<string, string> }
interface Nic { name: string; 'hardware-address'?: string | null; 'ip-addresses'?: { 'ip-address': string; 'ip-address-type': string; prefix?: number }[] }

function Report({ vm }: { vm: Vm }) {
  const why = needs(vm);
  const info = usePoll(async () => (why ? null : await api.get<GuestInfo>(`/v1/vms/${vm.id}/guest/info`)), 20000, [vm.id, vm.status]);
  const nics = usePoll(async () => (why ? null : await api.get<Nic[]>(`/v1/vms/${vm.id}/qga/network-interfaces`)), 20000, [vm.id, vm.status]);
  const g = info.data;
  return (
    <Card title="What the guest reports" action={<Hint text="Read from inside the guest by its agent, so it is the guest's own word: its OS, clock, logged-in users, mounted file systems and network addresses." label="Where does this come from?" />}>
      {why ? <p className="fx-muted">{why}</p> : info.loading && !g ? <p className="fx-muted">Asking the guest…</p> : info.error && !g ? <p className="fx-error" role="alert">{info.error.message}</p> : g ? (
        <>
          <KV rows={[['Operating system', g.os?.['pretty-name'] ?? g.os?.name ?? '—'], ['Kernel', g.os?.['kernel-release'] ?? '—'], ['Host name', g.host_name ?? '—'], ['Guest clock', g.time_ns ? new Date(g.time_ns / 1e6).toLocaleString() : '—'], ['Logged in', g.users?.length ? g.users.map((u) => u.user).join(', ') : 'nobody']]} />
          {g.filesystems?.length ? (
            <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Mounted at</th><th>Type</th><th>Used</th></tr></thead><tbody>{g.filesystems.map((f) => <tr key={f.mountpoint}><td className="fx-mono">{f.mountpoint}</td><td>{f.type}</td><td className="fx-muted">{f['total-bytes'] ? `${fmtBytes(f['used-bytes'] ?? 0)} of ${fmtBytes(f['total-bytes'])}` : '—'}</td></tr>)}</tbody></table></div>
          ) : null}
          {Object.entries(g.errors ?? {}).map(([k, v]) => <p key={k} className="fx-muted">The guest could not report {k}: {v}</p>)}
        </>
      ) : null}
      {nics.data?.length ? (
        <>
          <h3 className="fx-subhead">Network addresses</h3>
          <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Interface</th><th>MAC</th><th>Addresses</th></tr></thead><tbody>{nics.data.map((n) => <tr key={n.name}><td>{n.name}</td><td className="fx-mono">{n['hardware-address'] ?? '—'}</td><td className="fx-mono">{(n['ip-addresses'] ?? []).map((a) => `${a['ip-address']}/${a.prefix ?? ''}`).join('  ') || '—'}</td></tr>)}</tbody></table></div>
        </>
      ) : null}
    </Card>
  );
}

function Exec({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [d, setD] = useState<QgaExecDraft>({ path: '', args: '', powershell: '', timeout: '30' });
  const [res, setRes] = useState<{ exit_code: number; stdout: string; stderr: string } | null>(null);
  const [ping, setPing] = useState('');
  const why = needs(vm);
  const problem = qgaExecProblem(d);
  return (
    <Card title="Run a program by path" action={<AdminButton admin={admin} size="sm" busy={t.busy === 'ping'} disabled={!!why} why={why} onClick={() => t.run('ping', async () => { await api.post(`/v1/vms/${vm.id}/qga/ping`); setPing(`The guest agent answered at ${new Date().toLocaleTimeString()}`); })}>Ping agent</AdminButton>}>
      <p className="fx-muted" style={{ marginTop: 0 }}>Unlike the command box above, this runs one program with exact arguments, no shell, through the QEMU guest agent. It also works on Windows guests.</p>
      <Field label="Program" hint="Full path inside the guest.">{(i) => <input id={i} className="fx-input fx-mono" value={d.path} onChange={(e) => setD({ ...d, path: e.target.value, powershell: '' })} placeholder="/usr/bin/uname" />}</Field>
      <Field label="Arguments" hint="One per line, so quoting never matters.">{(i) => <textarea id={i} className="fx-input fx-mono" rows={2} value={d.args} onChange={(e) => setD({ ...d, args: e.target.value })} placeholder="-a" />}</Field>
      <Field label="Or PowerShell" hint="Windows guests: runs through powershell.exe -Command and replaces the program above.">{(i) => <textarea id={i} className="fx-input fx-mono" rows={2} value={d.powershell} onChange={(e) => setD({ ...d, powershell: e.target.value })} />}</Field>
      <Field label="Timeout (seconds)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={d.timeout} onChange={(e) => setD({ ...d, timeout: e.target.value.replace(/\D/g, '') })} />}</Field>
      {(d.path || d.powershell) && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <AdminButton admin={admin} variant="primary" busy={t.busy === 'exec'} disabled={!!why || !!problem} why={why || problem} onClick={() => t.run('exec', async () => setRes(await api.post<{ exit_code: number; stdout: string; stderr: string }>(`/v1/vms/${vm.id}/qga/exec`, qgaExecBody(d))))}><Play size={14} />Run</AdminButton>
      <ErrLine text={t.err} />
      {ping ? <p role="status">{ping}</p> : null}
      {res ? (
        <div style={{ marginTop: 12 }}>
          <Pill tone={execTone(res as ExecResult)}>exit {res.exit_code}</Pill>
          {res.stdout ? <pre className="fx-code" style={{ marginTop: 10 }}>{res.stdout}</pre> : null}
          {res.stderr ? <pre className="fx-code fx-code-err" style={{ marginTop: 10 }}>{res.stderr}</pre> : null}
        </div>
      ) : null}
    </Card>
  );
}

function ClockAndPassword({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [mode, setMode] = useState<'host' | 'rtc'>('host');
  const [user, setUser] = useState('');
  const [pw, setPw] = useState('');
  const [again, setAgain] = useState('');
  const [crypted, setCrypted] = useState(false);
  const why = needs(vm);
  const problem = passwordProblem(user, pw, again);
  return (
    <Card title="Clock and password">
      <h3 className="fx-subhead">Guest clock</h3>
      <Segmented label="Set the guest clock from" value={mode} onChange={setMode} options={[{ value: 'host', label: "This host's time" }, { value: 'rtc', label: "The guest's hardware clock" }]} />
      <p className="fx-muted">A guest that was paused, frozen or restored from a checkpoint wakes up with a stale clock. Setting it from the host's clock fixes that at once.</p>
      <AdminButton admin={admin} busy={t.busy === 'time'} disabled={!!why} why={why} onClick={() => t.run('time', () => api.post(`/v1/vms/${vm.id}/guest/time-sync`, timeSyncBody(mode)), 'Guest clock set')}>Set the clock</AdminButton>
      <h3 className="fx-subhead">Set a user's password</h3>
      <Field label="Guest user">{(i) => <input id={i} className="fx-input fx-mono" value={user} onChange={(e) => setUser(e.target.value)} autoComplete="off" />}</Field>
      <div className="fx-grid cols-2">
        <Field label="New password" hint={crypted ? 'A crypt(3) hash such as $6$…' : undefined}>{(i) => <input id={i} className="fx-input fx-mono" type="password" value={pw} onChange={(e) => setPw(e.target.value)} autoComplete="new-password" />}</Field>
        <Field label="Again">{(i) => <input id={i} className="fx-input fx-mono" type="password" value={again} onChange={(e) => setAgain(e.target.value)} autoComplete="new-password" />}</Field>
      </div>
      <label className="fx-check"><input type="checkbox" checked={crypted} onChange={(e) => setCrypted(e.target.checked)} /> What I typed is already a crypt hash</label>
      {(pw || again) && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <AdminButton admin={admin} variant="primary" busy={t.busy === 'pw'} disabled={!!why || !!problem} why={why || problem} onClick={() => t.run('pw', () => api.post(`/v1/vms/${vm.id}/guest/password`, passwordBody(user, pw, crypted)), `Password changed for ${user.trim()}`, async () => { setPw(''); setAgain(''); })}>Change password</AdminButton>
      <p className="fx-muted" style={{ marginBottom: 0 }}>The password goes to the guest agent and is not kept: this page forgets it as soon as it is sent.</p>
      <ErrLine text={t.err} />
    </Card>
  );
}

function Firewall({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const [name, setName] = useState('');
  const [port, setPort] = useState('');
  const [proto, setProto] = useState<'tcp' | 'udp'>('tcp');
  const why = needs(vm);
  const problem = firewallProblem(name, port);
  return (
    <Card title="Windows firewall" action={<Hint text="Opens or closes an inbound port in the Windows firewall inside the guest, through the guest agent. Name the rule so you can close it later." label="What does this do?" />}>
      <div className="fx-grid cols-2">
        <Field label="Rule name">{(i) => <input id={i} className="fx-input" value={name} onChange={(e) => setName(e.target.value)} placeholder="rdp-temporary" />}</Field>
        <Field label="Port">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={port} onChange={(e) => setPort(e.target.value.replace(/\D/g, ''))} />}</Field>
      </div>
      <Segmented label="Protocol" value={proto} onChange={setProto} options={[{ value: 'tcp', label: 'TCP' }, { value: 'udp', label: 'UDP' }]} />
      {(name || port) && problem ? <p className="fx-error" role="alert">{problem}</p> : null}
      <div className="fx-actions" style={{ marginTop: 12 }}>
        <AdminButton admin={admin} variant="primary" busy={t.busy === 'open'} disabled={!!why || !!problem} why={why || problem} onClick={() => t.run('open', () => api.post(`/v1/vms/${vm.id}/qga/firewall/open`, firewallOpenBody(name, port, proto)), `Port ${port} opened`)}>Open the port</AdminButton>
        <AdminButton admin={admin} busy={t.busy === 'close'} disabled={!!why || !name.trim()} why={why || 'Name the rule to close.'} onClick={() => t.run('close', () => api.post(`/v1/vms/${vm.id}/qga/firewall/close`, { name: name.trim() }), `Rule ${name.trim()} closed`)}>Close the rule</AdminButton>
      </div>
      <ErrLine text={t.err} />
    </Card>
  );
}

function FsFreeze({ vm, notify, admin }: ToolProps) {
  const t = useTool(notify);
  const why = needs(vm);
  const st = usePoll(async () => (why ? null : (await api.get<{ status: string }>(`/v1/vms/${vm.id}/qga/fsfreeze-status`).catch(() => null))?.status ?? null), 6000, [vm.id, vm.status]);
  const [ask, setAsk] = useState(false);
  const frozen = st.data === 'frozen';
  return (
    <Card title="Freeze the guest's file systems" action={<Hint text="Flushes and holds all writes inside the guest so a disk copy taken meanwhile is consistent. Anything that writes blocks until you thaw, so keep it short. Backups do this for you when they can." label="Why freeze?" />}>
      <p style={{ marginTop: 0 }}>{why ? <span className="fx-muted">{why}</span> : st.data == null ? <span className="fx-muted">{st.loading ? 'Asking the guest…' : 'The guest did not report.'}</span> : <>{frozen ? <Pill tone="warn">frozen</Pill> : <Pill tone="ok">thawed</Pill>} <span className="fx-muted">{fsStatusText(st.data)}</span></>}</p>
      <div className="fx-actions">
        <AdminButton admin={admin} disabled={!!why || frozen} why={why || 'Already frozen.'} onClick={() => { t.clear(); setAsk(true); }}><Snowflake size={14} />Freeze…</AdminButton>
        <AdminButton admin={admin} variant="primary" busy={t.busy === 'thaw'} disabled={!!why || !frozen} why={why || 'Not frozen.'} onClick={() => t.run('thaw', () => api.post(`/v1/vms/${vm.id}/qga/fsthaw`), 'File systems thawed', async () => { await st.refresh(); })}>Thaw</AdminButton>
      </div>
      <ErrLine text={ask ? '' : t.err} />
      <Confirm open={ask} title={`Freeze ${vm.name}'s file systems`} verb="Freeze" danger busy={t.busy === 'freeze'} error={t.err} onClose={() => setAsk(false)} onConfirm={() => t.run('freeze', () => api.post(`/v1/vms/${vm.id}/qga/fsfreeze`), 'File systems frozen', async () => { setAsk(false); await st.refresh(); })}>
        <p>Every write inside <b>{vm.name}</b> blocks until you thaw it. Programs that write to disk, including logging and shells, stop answering. The guest agent thaws it on its own after a timeout.</p>
      </Confirm>
    </Card>
  );
}

export function GuestToolsTab(p: ToolProps) {
  return (
    <div className="fx-grid">
      <RoleNote admin={p.admin} />
      <GuestTab id={p.vm.id} running={p.vm.status === 'running'} qga={qgaOn(p.vm)} notify={p.notify} />
      <Report vm={p.vm} />
      <Exec {...p} />
      <ClockAndPassword {...p} />
      <FsFreeze {...p} />
      <Firewall {...p} />
    </div>
  );
}
