// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Reaching into a session: preview URLs to one guest port, a headless browser with its DevTools endpoint, the image readiness
// check, the ssh command and a wait for the screen to change. A preview URL is a credential: shown once, listed masked after.
import { useState } from 'react';
import { ExternalLink } from 'lucide-react';
import { Button, Card, EmptyState, Field, Pill, Skeleton, api, apiBase, left, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type SshTarget, absoluteUrl, maskSecret, portProblem, secondsProblem, sshCommand } from '../lib/agentSession';
import { Confirm, Err, ReadOnlyNote, ShowOnce, useBusy, useMay } from './agentUi';

interface Preview { token: string; port: number; created_at: string; expires_at: string }
interface BrowserStart { binary: string; port: number; reused: boolean; preview: Made; cdp: { http: string } }
interface Made { token: string; url: string; port: number; expires_at: string }
const abs = (path: string) => absoluteUrl(location.origin, apiBase(), path);

export function PreviewSection({ id, notify }: { id: string; notify: Notify }) {
  const list = usePoll(async () => (await api.get<{ items: Preview[] }>(`/v1/agents/sessions/${id}/previews`)).items ?? [], 8000, [id]);
  const [port, setPort] = useState('3000');
  const [ttl, setTtl] = useState('3600');
  const [problem, setProblem] = useState('');
  const [made, setMade] = useState<{ label: string; url: string } | null>(null);
  const [revoke, setRevoke] = useState<Preview | null>(null);
  const [bport, setBport] = useState('9222');
  const [browser, setBrowser] = useState<{ binary: string; port: number; reused: boolean; cdp: string } | null>(null);
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const create = async () => {
    const p = portProblem(port) || secondsProblem(ttl, 86400);
    setProblem(p);
    if (p) return;
    const r = await run('make', () => api.post<Made>(`/v1/agents/sessions/${id}/preview`, { port: Number(port), ttl_seconds: Number(ttl) }));
    if (r.ok) { setMade({ label: `The preview URL for port ${r.value.port}`, url: abs(r.value.url) }); await list.refresh(); }
  };
  const startBrowser = async () => {
    const p = portProblem(bport, 1024) || secondsProblem(ttl, 86400);
    setProblem(p);
    if (p) return;
    const r = await run('browser', () => api.post<BrowserStart>(`/v1/agents/sessions/${id}/browser`, { port: Number(bport), ttl_seconds: Number(ttl) }));
    if (r.ok) { setBrowser({ binary: r.value.binary, port: r.value.port, reused: r.value.reused, cdp: abs(r.value.cdp.http) }); await list.refresh(); }
  };
  const doRevoke = async () => {
    if (!revoke) return;
    const r = await run('revoke', () => api.del(`/v1/agents/sessions/${id}/preview/${revoke.token}`), 'Preview closed');
    if (r.ok) { setRevoke(null); await list.refresh(); }
  };
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Open a preview URL">
        <p className="fx-muted">A link to one port of the session, for opening a dev server in your browser. <b>Anyone who has the link can reach that port without signing in</b> until it expires or you close it.</p>
        <Field label="Guest port">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={port} disabled={!may} title={why} onChange={(e) => setPort(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Field label="Open for (seconds)" hint="1 to 86400 (a day).">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={ttl} disabled={!may} onChange={(e) => setTtl(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Button variant="primary" busy={busy === 'make'} disabled={!may} title={why} onClick={() => void create()}>Create preview URL</Button>
        <Err text={problem} />
        {made ? <div style={{ marginTop: 14 }}><ShowOnce label={made.label} value={made.url} onDone={() => setMade(null)} /><a className="fx-btn fx-btn-secondary fx-btn-sm" href={made.url} target="_blank" rel="noreferrer" style={{ marginTop: 10, display: 'inline-flex' }}><ExternalLink size={14} />Open in a new tab</a></div> : null}
      </Card>
      <Card title="Open previews">
        {list.loading && !list.data ? <Skeleton h={70} /> : list.error && !list.data ? <Err text={list.error.message} /> : (list.data ?? []).length === 0 ? <EmptyState title="No open previews" body="A preview you open appears here until it expires. The link itself is not shown again." /> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Port</th><th>Link</th><th>Expires</th><th /></tr></thead>
            <tbody>{(list.data ?? []).map((p) => (
              <tr key={p.token}><td>{p.port}</td><td className="fx-mono fx-muted">{maskSecret(p.token)}</td><td className="fx-muted">{left(p.expires_at)}</td>
                <td><span className="fx-row-actions"><Button size="sm" disabled={!may} title={why} onClick={() => setRevoke(p)}>Close</Button></span></td></tr>))}</tbody></table></div>
        )}
      </Card>
      <Card title="Headless browser" action={<span className="fx-muted" title="Chrome DevTools Protocol: the way automation tools drive a browser">CDP</span>}>
        <p className="fx-muted">Starts Chromium in the session and opens a preview to its DevTools endpoint, so a tool such as Playwright can drive it. Needs Chromium and <code className="fx-mono">socat</code> in the guest image (the Environment tab checks). Starting it again reuses one that is running.</p>
        <Field label="DevTools port in the guest" hint="1024 or higher.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={bport} disabled={!may} title={why} onChange={(e) => setBport(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Button busy={busy === 'browser'} disabled={!may} title={why} onClick={() => void startBrowser()}>Start the browser</Button>
        {browser ? <div style={{ marginTop: 14 }}><p><Pill tone="ok">{browser.reused ? 'already running' : 'started'}</Pill> <span className="fx-mono">{browser.binary}</span> on port {browser.port}</p><ShowOnce label="The DevTools address" value={browser.cdp} onDone={() => setBrowser(null)} /></div> : null}
      </Card>
      <Confirm open={!!revoke} title="Close this preview?" body={<>Port {revoke?.port} stops being reachable through this link straight away. Anyone using it loses access.</>} action="Close preview" busy={busy === 'revoke'} onConfirm={doRevoke} onClose={() => setRevoke(null)} />
    </div>
  );
}

interface Probe { tools: Record<string, string>; system: { arch?: string; kernel?: string }; ready_for: Record<string, boolean> }
const READY_LABEL: Record<string, string> = { git: 'Git', promote: 'Promote changes', build_node: 'Build Node', build_python: 'Build Python', build_rust: 'Build Rust', build_c: 'Build C', browser_cdp: 'Browser (DevTools)', browser_cdp_through_preview: 'Browser through a preview', playwright: 'Playwright' };

export function EnvironmentSection({ id, notify }: { id: string; notify: Notify }) {
  const [probe, setProbe] = useState<Probe | null>(null);
  const [ssh, setSsh] = useState<SshTarget | null>(null);
  const [sshErr, setSshErr] = useState('');
  const [probeErr, setProbeErr] = useState('');
  const [wait, setWait] = useState('10');
  const [waited, setWaited] = useState<{ changed: boolean; waited_ms: number; width: number; height: number } | null>(null);
  const [waitErr, setWaitErr] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const check = async () => {
    setProbeErr('');
    const r = await run('probe', () => api.get<Probe>(`/v1/agents/sessions/${id}/probe`));
    if (r.ok) setProbe(r.value);
    else setProbeErr('The check could not run. The session must be running.');
  };
  const showSsh = async () => {
    setSshErr('');
    try { setSsh(await api.get<SshTarget>(`/v1/agents/sessions/${id}/ssh`)); } catch (e) { setSsh(null); setSshErr((e as Error).message); }
  };
  const doWait = async () => {
    const p = secondsProblem(wait, 60);
    setWaitErr(p);
    if (p) return;
    try { setWaited(await api.post(`/v1/agents/sessions/${id}/screen/wait`, { timeout_seconds: Number(wait) })); } catch (e) { setWaited(null); setWaitErr((e as Error).message); }
  };
  const [shown, setShown] = useState(false);
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Is the image ready?" action={<Button size="sm" busy={busy === 'probe'} onClick={() => void check()}>Check now</Button>}>
        <p className="fx-muted">Looks for the tools the session features need (git, compilers, Chromium, socat) with one short command in the guest.</p>
        <Err text={probeErr} />
        {probe ? (
          <>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8, marginTop: 10 }}>{Object.entries(probe.ready_for).map(([k, ok]) => <Pill key={k} tone={ok ? 'ok' : 'idle'}>{READY_LABEL[k] ?? k}{ok ? '' : ': missing'}</Pill>)}</div>
            <p className="fx-muted" style={{ marginTop: 10 }}>{probe.system.arch ?? 'unknown arch'} · kernel {probe.system.kernel ?? 'unknown'} · {Object.keys(probe.tools).length} tools found</p>
            <div className="fx-table-wrap"><table className="fx-table"><tbody>{Object.entries(probe.tools).map(([k, v]) => <tr key={k}><td>{k}</td><td className="fx-mono fx-muted">{v}</td></tr>)}</tbody></table></div>
          </>
        ) : <p className="fx-muted" style={{ marginTop: 10 }}>Not checked yet.</p>}
      </Card>
      <Card title="Connect with ssh" action={<Button size="sm" disabled={!may} title={why} onClick={() => void showSsh()}>Show the command</Button>}>
        <p className="fx-muted">For an ssh client on the machine that runs the daemon (scp, rsync, an editor's remote mode). The key is the host's shared sandbox key, so this is for the host's operator.</p>
        <Err text={sshErr} />
        {ssh ? (
          <>
            <pre className="fx-code" style={{ marginTop: 10, whiteSpace: 'pre-wrap' }}>{sshCommand(ssh)}</pre>
            <p className="fx-muted">Key file on the host: <span className="fx-mono">{ssh.identity_file ?? 'none'}</span>. {ssh.note}</p>
            <Button size="sm" onClick={() => navigator.clipboard.writeText(sshCommand(ssh)).then(() => (setShown(true), notify('Copied the ssh command')), () => notify('Copy blocked by the browser', 'bad'))}>{shown ? 'Copied' : 'Copy'}</Button>
          </>
        ) : null}
      </Card>
      <Card title="Wait for the screen">
        <p className="fx-muted">For sessions with a display (macOS guests): returns when the screen differs from how it looks now, or when the time is up. Needs the screen permission; other sessions answer with an error.</p>
        <Field label="Wait at most (seconds)" hint="1 to 60.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={wait} disabled={!may} onChange={(e) => setWait(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Button busy={busy === 'wait'} disabled={!may} title={why} onClick={() => void run('wait', doWait)}>Wait</Button>
        <Err text={waitErr} />
        {waited ? <p style={{ marginTop: 12 }}><Pill tone={waited.changed ? 'ok' : 'idle'}>{waited.changed ? 'The screen changed' : 'No change'}</Pill> after {(waited.waited_ms / 1000).toFixed(1)} s · {waited.width} × {waited.height}</p> : null}
      </Card>
    </div>
  );
}
