// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The rest of a sandbox's lifecycle: dry runs and change tracking (baseline, changes), the detail of a changeset, reading
// and writing its files, what runtime it uses (inspect), what this host can run (runtimes) and the warm pool.
import { useEffect, useState } from 'react';
import { Button, Card, EmptyState, Field, KV, Pill, Sheet, Skeleton, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type ExecResult, baseName, download, execFailure, execTone, fmtUnix, fromBase64 } from '../lib/exec';
import { type ChangeSet, changeTotal, changeWords, filePathProblem, secondsProblem, splitPaths, toB64Utf8, utf8Text, warmProblem } from '../lib/agentSession';
import { Confirm, Err, ReadOnlyNote, useBusy, useMay } from './agentUi';

/* ----------------------------------------------------------------- changes */
export function ChangeLists({ c }: { c?: ChangeSet }) {
  if (!c || changeTotal(c) === 0) return <p className="fx-muted">No files changed{c?.unchanged != null ? ` (${c.unchanged.toLocaleString()} unchanged)` : ''}.</p>;
  const rows: [string, string[], 'ok' | 'warn' | 'bad'][] = [['added', c.added ?? [], 'ok'], ['changed', c.modified ?? [], 'warn'], ['deleted', c.deleted ?? [], 'bad']];
  return (
    <div className="fx-table-wrap"><table className="fx-table"><tbody>
      {rows.flatMap(([k, ps, tone]) => ps.slice(0, 200).map((p) => <tr key={k + p}><td><Pill tone={tone}>{k}</Pill></td><td className="fx-mono" style={{ minWidth: 150, overflowWrap: 'anywhere' }}>{p}</td></tr>))}
    </tbody></table>{changeTotal(c) > 200 ? <p className="fx-muted">Showing the first 200 of {changeTotal(c).toLocaleString()}.</p> : null}</div>
  );
}

interface DryRunReply { changes: ChangeSet; exit_code: number; stdout: string; stderr: string; discarded: boolean; reverted_via: string; paths: string[] }

export function DryRunCard({ id, notify }: { id: string; notify: Notify }) {
  const [cmd, setCmd] = useState('');
  const [paths, setPaths] = useState('');
  const [timeout, setTimeoutS] = useState('120');
  const [res, setRes] = useState<DryRunReply | null>(null);
  const [problem, setProblem] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const go = async () => {
    const p = secondsProblem(timeout, 3600);
    setProblem(p);
    if (p) return;
    const ps = splitPaths(paths);
    const r = await run('dry', () => api.post<DryRunReply>(`/v1/sandboxes/${id}/dry-run`, { command: cmd.trim(), timeout_seconds: Number(timeout), ...(ps.length ? { paths: ps } : {}) }));
    if (r.ok) setRes(r.value);
  };
  return (
    <Card title="Dry run">
      <p className="fx-muted">Runs the command, reports what it changed, then <b>undoes it</b>: the sandbox ends up exactly as before. Use Speculate on the Changes tab to keep the result as a changeset you can apply.</p>
      <Field label="Command">{(i) => <input id={i} className="fx-input fx-mono" value={cmd} disabled={!may} title={why} placeholder="npm install" onChange={(e) => setCmd(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && cmd.trim() && !busy && void go()} />}</Field>
      <Field label="Watch these folders (optional)" hint="One per line or comma separated. Empty watches the workspace.">{(i) => <input id={i} className="fx-input fx-mono" value={paths} disabled={!may} onChange={(e) => setPaths(e.target.value)} placeholder="/workspace" />}</Field>
      <Field label="Give up after (seconds)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={timeout} disabled={!may} onChange={(e) => setTimeoutS(e.target.value.replace(/\D/g, ''))} />}</Field>
      <Button variant="primary" busy={busy === 'dry'} disabled={!may || !cmd.trim()} title={why} onClick={() => void go()}>Dry run</Button>
      <Err text={problem} />
      {res ? (
        <div style={{ marginTop: 16 }}>
          <p><Pill tone={res.exit_code === 0 ? 'ok' : 'bad'}>exit {res.exit_code}</Pill> {res.discarded ? <Pill tone="info">undone via {res.reverted_via.replace('-', ' ')}</Pill> : <Pill tone="warn">not undone</Pill>} <span className="fx-muted">{changeWords(res.changes)}</span></p>
          <ChangeLists c={res.changes} />
          {res.stdout ? <pre className="fx-code" style={{ marginTop: 10 }}>{res.stdout}</pre> : null}
          {res.stderr ? <pre className="fx-code fx-code-err" style={{ marginTop: 10 }}>{res.stderr}</pre> : null}
        </div>
      ) : null}
    </Card>
  );
}

export function BaselineCard({ id, notify }: { id: string; notify: Notify }) {
  const [paths, setPaths] = useState('/workspace');
  const [base, setBase] = useState<{ files: number; mode: string; paths: string[] } | null>(null);
  const [seen, setSeen] = useState<(ChangeSet & { paths: string[]; baseline_taken_at_unix: number }) | null>(null);
  const [ask, setAsk] = useState(false);
  const [problem, setProblem] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const set = async () => {
    setAsk(false);
    const ps = splitPaths(paths);
    const r = await run('base', () => api.post<{ files: number; mode: string; paths: string[] }>(`/v1/sandboxes/${id}/baseline`, { paths: ps }), 'Baseline recorded');
    if (r.ok) { setBase(r.value); setSeen(null); }
  };
  const look = async () => {
    const ps = splitPaths(paths);
    const r = await run('chg', () => api.post<NonNullable<typeof seen>>(`/v1/sandboxes/${id}/changes`, ps.length ? { paths: ps } : {}));
    if (r.ok) setSeen(r.value);
  };
  const start = () => {
    const bad = splitPaths(paths).map(filePathProblem).find(Boolean) || (splitPaths(paths).length ? '' : 'Name at least one folder.');
    setProblem(bad);
    if (!bad) setAsk(true);
  };
  return (
    <Card title="Baseline and changes">
      <p className="fx-muted">Remember how the files look now (the baseline), work in the sandbox, then ask what changed since. The baseline is a list of fingerprints, not a copy: it tells you what changed but cannot restore it.</p>
      <Field label="Folders" hint="One per line or comma separated, absolute.">{(i) => <input id={i} className="fx-input fx-mono" value={paths} disabled={!may} title={why} onChange={(e) => setPaths(e.target.value)} />}</Field>
      <div className="fx-row-actions" style={{ justifyContent: 'flex-start' }}>
        <Button busy={busy === 'base'} disabled={!may} title={why} onClick={start}>Record a baseline</Button>
        <Button variant="primary" busy={busy === 'chg'} disabled={!may} title={why} onClick={() => void look()}>What changed since?</Button>
      </div>
      <Err text={problem} />
      {base ? <p className="fx-muted" style={{ marginTop: 10 }}>Baseline taken: {base.files.toLocaleString()} files under {base.paths.join(', ')}.</p> : null}
      {seen ? <div style={{ marginTop: 14 }}><p className="fx-muted">Since the baseline of {fmtUnix(seen.baseline_taken_at_unix)}: {changeWords(seen)}.</p><ChangeLists c={seen} /></div> : null}
      <Confirm open={ask} title="Replace the baseline?" body={<>A new baseline of {splitPaths(paths).join(', ')} replaces any earlier one. Changes are counted from this moment.</>} action="Record baseline" danger={false} busy={busy === 'base'} onConfirm={() => void set()} onClose={() => setAsk(false)} />
    </Card>
  );
}

/* --------------------------------------------------------------- changeset */
interface ChangesetDetail { id: string; state: string; command: string; exit_code: number; stdout: string; stderr: string; created_at: number; expires_at: number; run_via: string; changes: ChangeSet; side_effects: { egress?: string; destinations?: string[]; replayable?: string[]; non_replayable?: string[] }; unstaged: string[]; error?: string | null; paths: string[] }

/** What one speculated command did: its result, the files it would change and the effects that cannot be replayed. */
export function ChangesetSheet({ sandbox, cs, onClose }: { sandbox: string; cs: string | null; onClose: () => void }) {
  const [d, setD] = useState<ChangesetDetail | null>(null);
  const [err, setErr] = useState('');
  useEffect(() => {
    setD(null);
    setErr('');
    if (!cs) return;
    let live = true;
    api.get<ChangesetDetail>(`/v1/sandboxes/${sandbox}/changesets/${cs}`).then((r) => live && setD(r)).catch((e: Error) => live && setErr(e.message));
    return () => { live = false; };
  }, [sandbox, cs]);
  return (
    <Sheet open={!!cs} title="Changeset" onClose={onClose}>
      {err ? <Err text={err} /> : !d ? <Skeleton h={140} /> : (
        <>
          <p><Pill tone={d.state === 'applied' ? 'ok' : d.state === 'failed' ? 'bad' : d.state === 'pending' ? 'warn' : 'info'}>{d.state}</Pill> <span className="fx-muted">{changeWords(d.changes)}</span></p>
          <KV rows={[['Command', <code className="fx-mono" key="c">{d.command}</code>], ['Result', <Pill key="r" tone={d.exit_code === 0 ? 'ok' : 'bad'}>exit {d.exit_code}</Pill>], ['Run in', d.run_via.replace('-', ' ')], ['Recorded', fmtUnix(d.created_at)], ['Kept until', fmtUnix(d.expires_at)]]} />
          {d.error ? <Err text={d.error} /> : null}
          {d.unstaged.length ? <div className="fx-note" role="status"><b>Cannot be applied.</b> The contents of {d.unstaged.length} changed file{d.unstaged.length === 1 ? ' was' : 's were'} too big to keep: {d.unstaged.slice(0, 5).join(', ')}.</div> : null}
          <h3 style={{ marginTop: 16 }}>Files</h3>
          <ChangeLists c={d.changes} />
          <h3 style={{ marginTop: 16 }}>Side effects</h3>
          <p className="fx-muted">Network access during the run: {d.side_effects.egress?.replace('_', ' ') ?? 'unknown'}{d.side_effects.destinations?.length ? ` (${d.side_effects.destinations.join(', ')})` : ''}.</p>
          {d.side_effects.replayable?.length ? <p><b>Applying will redo:</b> <span className="fx-muted">{d.side_effects.replayable.join('; ')}</span></p> : null}
          {d.side_effects.non_replayable?.length ? <p><b>May already have happened for real, and applying will not redo or undo:</b> <span className="fx-muted">{d.side_effects.non_replayable.join('; ')}</span></p> : null}
          {d.stdout ? <><h3 style={{ marginTop: 16 }}>Output</h3><pre className="fx-code">{d.stdout}</pre></> : null}
          {d.stderr ? <pre className="fx-code fx-code-err" style={{ marginTop: 10 }}>{d.stderr}</pre> : null}
        </>
      )}
    </Sheet>
  );
}

/* ------------------------------------------------------------------- files */
export function SandboxFiles({ id, notify }: { id: string; notify: Notify }) {
  const [path, setPath] = useState('/workspace/');
  const [loaded, setLoaded] = useState<{ path: string; text: string | null; b64: string; mode: number } | null>(null);
  const [text, setText] = useState('');
  const [dest, setDest] = useState('');
  const [ask, setAsk] = useState(false);
  const [problem, setProblem] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const read = async () => {
    const bad = filePathProblem(path.trim());
    setProblem(bad);
    if (bad) return;
    const r = await run('read', async () => {
      const x = await api.post<ExecResult & { content_base64?: string; mode?: number }>(`/v1/sandboxes/${id}/fs/read`, { path: path.trim() });
      const f = execFailure(x);
      if (f) throw new Error(f);
      return x;
    });
    if (r.ok) {
      const t = utf8Text(r.value.content_base64 ?? '');
      setLoaded({ path: path.trim(), text: t, b64: r.value.content_base64 ?? '', mode: r.value.mode ?? 0o644 });
      setText(t ?? '');
      setDest(path.trim());
    }
  };
  const write = async () => {
    setAsk(false);
    const r = await run('write', async () => {
      const x = await api.post<ExecResult>(`/v1/sandboxes/${id}/fs/write`, { path: dest.trim(), content_base64: toB64Utf8(text), ...(loaded && loaded.path === dest.trim() ? { mode: loaded.mode } : {}) });
      const f = execFailure(x);
      if (f) throw new Error(f);
    }, `Wrote ${baseName(dest)}`);
    if (r.ok && loaded) setLoaded({ ...loaded, path: dest.trim(), text });
  };
  const start = () => {
    const bad = filePathProblem(dest.trim());
    setProblem(bad);
    if (!bad) setAsk(true);
  };
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Read a file">
        <p className="fx-muted">Reads one file from inside the sandbox. Files over a few MiB are better fetched with the CLI.</p>
        <div className="fx-rule-form" style={{ gridTemplateColumns: '1fr auto' }}>
          <input className="fx-input fx-mono" aria-label="File path" value={path} disabled={!may} title={why} onChange={(e) => setPath(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && void read()} />
          <Button variant="primary" busy={busy === 'read'} disabled={!may} title={why} onClick={() => void read()}>Read</Button>
        </div>
        <Err text={problem} />
        {loaded ? (loaded.text == null ? (
          <div style={{ marginTop: 12 }}><p className="fx-muted">This file is not text. You can download it.</p><Button size="sm" onClick={() => download(baseName(loaded.path), fromBase64(loaded.b64))}>Download</Button></div>
        ) : null) : null}
      </Card>
      {(loaded && loaded.text != null) || dest ? (
        <Card title="Write a file">
          <Field label="Path">{(i) => <input id={i} className="fx-input fx-mono" value={dest} disabled={!may} onChange={(e) => setDest(e.target.value)} />}</Field>
          <Field label="Contents">{(i) => <textarea id={i} className="fx-input fx-mono" rows={12} spellCheck={false} value={text} readOnly={!may} onChange={(e) => setText(e.target.value)} style={{ width: '100%', resize: 'vertical' }} />}</Field>
          <Button variant="primary" busy={busy === 'write'} disabled={!may || !dest.trim()} title={why} onClick={start}>Write file</Button>
        </Card>
      ) : (
        <Card title="Write a file">
          <p className="fx-muted">Read a file to edit it, or choose a new path to create one.</p>
          <Button disabled={!may} title={why} onClick={() => { setDest(path.trim() || '/workspace/'); setText(''); }}>Start a new file</Button>
        </Card>
      )}
      <Confirm open={ask} title="Write this file?" body={<>Writes {new TextEncoder().encode(text).length.toLocaleString()} bytes to <code className="fx-mono">{dest}</code> in the sandbox. An existing file at that path is replaced.</>} action="Write" danger={false} busy={busy === 'write'} onConfirm={() => void write()} onClose={() => setAsk(false)} />
    </div>
  );
}

/* ----------------------------------------------------------------- runtime */
interface Inspect { runtime: string; decision: { runtime: string; reason: string; isolation: string; warning?: string | null }; manager: string; rootless: boolean; image: string; manifest_digest: string; state: { running: boolean; pid?: number | null; exit_code?: number | null }; unit: string; systemd_run: string[]; cgroup_files: [string, string][] }

export function RuntimeTab({ id }: { id: string }) {
  const q = usePoll(async () => {
    try { return { d: await api.get<Inspect>(`/v1/sandboxes/${id}/inspect`), err: '' }; } catch (e) { return { d: null, err: (e as Error).message }; }
  }, 10000, [id]);
  if (q.loading && !q.data) return <Skeleton h={140} />;
  const d = q.data?.d;
  if (!d) return <Card title="Runtime"><EmptyState title="Not a native container sandbox" body={q.data?.err || 'Only a sandbox that runs as a native container has a unit to show. A sandbox that runs as a virtual machine is inspected from the Machines page.'} /></Card>;
  return (
    <div className="fx-grid">
      <Card title="How it runs" action={<Pill tone={d.state.running ? 'ok' : 'idle'}>{d.state.running ? `running${d.state.pid ? ` (pid ${d.state.pid})` : ''}` : d.state.exit_code != null ? `exited ${d.state.exit_code}` : 'stopped'}</Pill>}>
        <KV rows={[['Runtime', d.decision.runtime], ['Why', d.decision.reason], ['Isolation', d.decision.isolation], ['Manager', `${d.manager}${d.rootless ? ' (rootless)' : ''}`], ['Image', <span className="fx-mono" key="i">{d.image}</span>], ['Digest', <span className="fx-mono" key="d" style={{ overflowWrap: 'anywhere' }}>{d.manifest_digest}</span>]]} />
        {d.decision.warning ? <div className="fx-note" role="status" style={{ marginTop: 10 }}><b>Accepted risk.</b> {d.decision.warning}</div> : null}
      </Card>
      <Card title="Unit file"><p className="fx-muted">The container as a systemd unit: read it, copy it, reuse it.</p><pre className="fx-code" style={{ maxHeight: 320, overflow: 'auto' }}>{d.unit}</pre></Card>
      <Card title="Started with"><pre className="fx-code" style={{ whiteSpace: 'pre-wrap' }}>{d.systemd_run.join(' ')}</pre>{d.cgroup_files.length ? <div className="fx-table-wrap"><table className="fx-table"><tbody>{d.cgroup_files.map(([k, v]) => <tr key={k}><td className="fx-mono">{k}</td><td className="fx-mono fx-muted">{v}</td></tr>)}</tbody></table></div> : null}</Card>
    </div>
  );
}

/* --------------------------------------------------------- host: runtimes */
interface Verdict { available: boolean; why?: string }
interface RuntimeReport { manager: string; support: Record<string, Verdict>; defaults: { runtime?: string; trust?: string; allow_untrusted?: boolean }; doctor: { level: string; name: string; detail: string; fix?: string }[] }
const WHAT: Record<string, string> = { container: 'Native container (shares the host kernel, starts fastest)', vm_image: 'Virtual machine from an image', vm_plain: 'Plain virtual machine' };

export function RuntimesCard() {
  const q = usePoll(() => api.get<RuntimeReport>('/v1/sandbox/runtimes'), 30000);
  const r = q.data;
  return (
    <Card title="What this host can run">
      {q.loading && !r ? <Skeleton h={90} /> : q.error && !r ? <Err text={q.error.message} /> : r ? (
        <>
          <div className="fx-table-wrap"><table className="fx-table"><tbody>{Object.entries(r.support).map(([k, v]) => (
            <tr key={k}><td>{WHAT[k] ?? k}</td><td><Pill tone={v.available ? 'ok' : 'warn'}>{v.available ? 'available' : 'unavailable'}</Pill></td><td className="fx-muted">{v.why ?? ''}</td></tr>))}</tbody></table></div>
          <p className="fx-muted" style={{ marginTop: 10 }}>Default: {r.defaults.runtime ?? 'vm'}, trust {r.defaults.trust ?? 'untrusted'}{r.defaults.allow_untrusted ? ', untrusted code may use containers' : ''} · manager {r.manager}</p>
          {r.doctor.filter((l) => l.level !== 'ok').map((l) => <div key={l.name} className="fx-note" role="status" style={{ marginTop: 8 }}><b>{l.name}.</b> {l.detail}{l.fix ? <> Fix: <span className="fx-mono">{l.fix}</span></> : null}</div>)}
        </>
      ) : null}
    </Card>
  );
}

/* --------------------------------------------------------------- warm pool */
export function WarmCard({ ready, configured, notify, onDone }: { ready?: number; configured?: number; notify: Notify; onDone: () => void }) {
  const [n, setN] = useState(String(Math.max(configured ?? 2, 1)));
  const [problem, setProblem] = useState('');
  const [ask, setAsk] = useState(false);
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const go = async () => {
    setAsk(false);
    const r = await run('warm', () => api.post<{ target: number }>('/v1/sandboxes/warm', { count: Number(n) }));
    if (r.ok) { notify(`Warming up to ${r.value.target} ready sandboxes in the background`); onDone(); }
  };
  return (
    <Card title="Warm pool">
      <p className="fx-muted">Ready-to-go stopped machines with their memory saved, so a new sandbox starts in a blink. Now {ready ?? 0} ready{configured != null ? ` of ${configured} configured` : ''}. Each slot keeps a 2 GiB machine and its saved memory on disk.</p>
      <Field label="Slots to have ready" hint="1 to 64. Filling happens in the background.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={n} disabled={!may} title={why} onChange={(e) => setN(e.target.value.replace(/\D/g, ''))} />}</Field>
      <Button busy={busy === 'warm'} disabled={!may} title={why} onClick={() => { const p = warmProblem(n); setProblem(p); if (!p) setAsk(true); }}>Fill the pool</Button>
      <Err text={problem} />
      <Confirm open={ask} title="Fill the warm pool?" body={<>Prepares {n} slot{n === '1' ? '' : 's'} in the background, using about {(Number(n) * 2).toLocaleString()} GiB of disk plus saved memory. This is host-wide.</>} action="Fill the pool" danger={false} busy={busy === 'warm'} onConfirm={() => void go()} onClose={() => setAsk(false)} />
    </Card>
  );
}
