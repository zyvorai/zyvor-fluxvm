// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// What an agent session did and how to go back: rewind points (settings, pin, undo, branch, find the command that broke
// something), the timeline of everything recorded, a replay of its commands in another session, and, for a fork, promoting
// its workspace changes into the parent. Every action that rewrites a machine says what it will do and asks first.
import { useState } from 'react';
import { Button, Card, EmptyState, Field, Pill, Segmented, Sheet, Skeleton, ago, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import {
  type PromotionPlan, type ReplayStep, type RewindState, type Step, REWIND_TRIGGERS, detailText, droppedBy, filterSteps, pointTitle, planWords, replayTone, stepTone, undoTarget,
} from '../lib/agentSession';
import { Confirm, Err, ReadOnlyNote, useBusy, useMay, WriteButton } from './agentUi';

type HSec = 'rewind' | 'timeline' | 'replay' | 'promote';
export interface SessionLite { id: string; agent: string; state: string; parent?: string | null; children?: string[]; capabilities?: { snapshot?: boolean } }

export function HistoryTab({ id, session, notify }: { id: string; session: SessionLite; notify: Notify }) {
  const [sec, setSec] = useState<HSec>('rewind');
  return (
    <div className="fx-grid">
      <Segmented label="History" value={sec} onChange={setSec} options={[{ value: 'rewind', label: 'Rewind' }, { value: 'timeline', label: 'Timeline' }, { value: 'replay', label: 'Replay' }, { value: 'promote', label: 'Promote' }]} />
      {sec === 'rewind' ? <RewindSection id={id} session={session} notify={notify} /> : sec === 'timeline' ? <TimelineSection id={id} /> : sec === 'replay' ? <ReplaySection id={id} notify={notify} /> : <PromoteSection id={id} session={session} notify={notify} />}
    </div>
  );
}

/* ------------------------------------------------------------------ rewind */
function RewindSection({ id, session, notify }: { id: string; session: SessionLite; notify: Notify }) {
  const rw = usePoll(() => api.get<RewindState>(`/v1/agents/sessions/${id}/rewind`), 5000, [id]);
  const st = rw.data;
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const [undo, setUndo] = useState<{ idx: number } | null>(null);
  const [branchAt, setBranchAt] = useState<string | null>(null);
  const [count, setCount] = useState('1');
  const [identity, setIdentity] = useState('best-effort');
  const [kids, setKids] = useState<{ id: string }[]>([]);
  const [draft, setDraft] = useState<{ enabled: boolean; max: string; memory: boolean; triggers: string[] } | null>(null);
  const [problem, setProblem] = useState('');
  const [bis, setBis] = useState(false);
  const [test, setTest] = useState('');
  const [good, setGood] = useState('');
  const [bad, setBad] = useState('');
  const [verdict, setVerdict] = useState<{ culprit: { command?: string; ran_after: string; at: string }; tested: { state: number; tag: string; passed: boolean; exit_code?: number | null }[]; ms: number } | null>(null);
  const cfg = draft ?? (st ? { enabled: st.enabled, max: String(st.max_points), memory: st.memory, triggers: st.triggers } : null);
  const points = [...(st?.points ?? [])].reverse();
  const saveCfg = async () => {
    if (!cfg) return;
    const n = Number(cfg.max);
    if (!Number.isInteger(n) || n < 1 || n > 50) return setProblem('Keep between 1 and 50 points.');
    if (cfg.triggers.length === 0) return setProblem('Choose at least one thing that takes a point.');
    setProblem('');
    const r = await run('cfg', () => api.post(`/v1/agents/sessions/${id}/rewind/config`, { enabled: cfg.enabled, max_points: n, memory: cfg.memory, triggers: cfg.triggers }), 'Rewind settings saved');
    if (r.ok) { setDraft(null); await rw.refresh(); }
  };
  const pin = (tag: string, pinned: boolean) => run('pin' + tag, () => api.post(`/v1/agents/sessions/${id}/rewind/pin`, { tag, pinned }), pinned ? 'Pinned' : 'Unpinned').then(() => rw.refresh());
  const doUndo = async () => {
    if (!undo || !st) return;
    const p = st.points[undo.idx];
    const r = await run('undo', () => api.post<{ rewound_to: { tag: string } }>(`/v1/agents/sessions/${id}/rewind/undo`, { to: p.tag }), 'The session is back at that point');
    if (r.ok) { setUndo(null); await rw.refresh(); }
  };
  const undoLast = () => st && st.points.length > 0 && setUndo({ idx: undoTarget(st.points, 1) });
  const doBranch = async () => {
    const n = Number(count);
    if (!branchAt) return;
    if (!Number.isInteger(n) || n < 1 || n > 32) return setProblem('Start 1 to 32 sessions.');
    setProblem('');
    const r = await run('branch', () => api.post<{ items: { id: string }[] }>(`/v1/agents/sessions/${id}/rewind/branch`, { tag: branchAt, count: n, identity }), 'Started from that point');
    if (r.ok) { setKids(r.value.items ?? []); setBranchAt(null); }
  };
  const doBisect = async () => {
    setBis(false);
    const r = await run('bisect', () => api.post<NonNullable<typeof verdict> & { machine_restored: boolean }>(`/v1/agents/sessions/${id}/rewind/bisect`, { test: test.trim(), ...(good ? { good } : {}), ...(bad ? { bad } : {}) }));
    if (r.ok) setVerdict(r.value);
  };
  if (rw.loading && !st) return <Skeleton h={160} />;
  if (rw.error && !st) return <Card title="Rewind"><Err text={rw.error.message} /></Card>;
  if (!st || !cfg) return null;
  const idxOf = (tag: string) => st.points.findIndex((p) => p.tag === tag);
  return (
    <>
      <ReadOnlyNote />
      <Card title="Rewind settings" action={<Pill tone={st.enabled ? 'ok' : 'idle'}>{st.enabled ? 'on' : 'off'}</Pill>}>
        <p className="fx-muted">When on, the daemon takes a snapshot just before each matching action, so you can put the machine back to how it was before any command. It costs disk and a moment per action.</p>
        {!session.capabilities?.snapshot ? <p className="fx-muted">This session's backend cannot snapshot, so rewind cannot be turned on.</p> : null}
        <label className="fx-check"><input type="checkbox" checked={cfg.enabled} disabled={!may} onChange={(e) => setDraft({ ...cfg, enabled: e.target.checked })} /> Take rewind points</label>
        <Field label="Points to keep" hint="1 to 50. The oldest unpinned point is dropped first.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={cfg.max} disabled={!may} title={why} onChange={(e) => setDraft({ ...cfg, max: e.target.value.replace(/\D/g, '') })} />}</Field>
        <label className="fx-check"><input type="checkbox" checked={cfg.memory && !!st.memory_available} disabled={!may || !st.memory_available} onChange={(e) => setDraft({ ...cfg, memory: e.target.checked })} /> Include memory (resume exactly where it was){st.memory_available ? '' : ' (not supported by this backend)'}</label>
        <fieldset style={{ border: 0, padding: 0, margin: '14px 0 0' }}>
          <legend className="fx-muted" style={{ padding: 0 }}>Take a point</legend>
          {REWIND_TRIGGERS.map((t) => <label key={t.id} className="fx-check" style={{ marginTop: 6 }}><input type="checkbox" checked={cfg.triggers.includes(t.id)} disabled={!may} onChange={(e) => setDraft({ ...cfg, triggers: e.target.checked ? [...cfg.triggers, t.id] : cfg.triggers.filter((x) => x !== t.id) })} />{t.label}</label>)}
        </fieldset>
        <div style={{ marginTop: 14 }}><Button variant="primary" busy={busy === 'cfg'} disabled={!may || !draft} title={why} onClick={() => void saveCfg()}>Save settings</Button></div>
        <Err text={problem} />
      </Card>
      <Card title="Rewind points" action={<Button size="sm" disabled={!may || points.length === 0} title={why} onClick={undoLast}>Undo the last command</Button>}>
        {points.length === 0 ? <EmptyState title="No rewind points" body={st.enabled ? 'Run a command in this session and a point is taken just before it.' : 'Turn rewind on above, then run commands: each one is preceded by a point you can go back to.'} /> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Taken just before</th><th>When</th><th /></tr></thead>
            <tbody>{points.map((p) => (
              <tr key={p.tag}>
                <td><span className="fx-mono">{pointTitle(p)}</span><div className="fx-muted" style={{ fontSize: 12 }}>{p.tag}{p.memory ? ' · with memory' : ''}</div>{p.pinned ? <Pill tone="info">pinned</Pill> : null}</td>
                <td className="fx-muted">{ago(p.created_at)}</td>
                <td><span className="fx-row-actions">
                  <Button size="sm" busy={busy === 'pin' + p.tag} disabled={!may} title={why} onClick={() => void pin(p.tag, !p.pinned)}>{p.pinned ? 'Unpin' : 'Pin'}</Button>
                  <Button size="sm" disabled={!may} title={why} onClick={() => setBranchAt(p.tag)}>Branch</Button>
                  <Button size="sm" variant="danger" disabled={!may} title={why} onClick={() => setUndo({ idx: idxOf(p.tag) })}>Go back here</Button>
                </span></td>
              </tr>))}</tbody></table></div>
        )}
        {kids.length ? <div className="fx-note" role="status" style={{ marginTop: 12 }}>Started {kids.length} session{kids.length === 1 ? '' : 's'}: {kids.map((k) => <a key={k.id} href={`#/agents/${k.id}`} style={{ marginRight: 8 }} className="fx-mono">{k.id.slice(0, 8)}</a>)}</div> : null}
      </Card>
      <Card title="Find the command that broke it">
        <p className="fx-muted">Give a command that succeeds when things are fine. The daemon restores the session to earlier points, runs it at each (a binary search), and names the first command after which it fails. The session is put back as it is now when it finishes.</p>
        <Field label="Test command" hint="Exit code 0 means the state is good. Each test may run for up to 60 seconds.">{(i) => <input id={i} className="fx-input fx-mono" value={test} disabled={!may} title={why} placeholder="npm test" onChange={(e) => setTest(e.target.value)} />}</Field>
        <div className="fx-rule-form" style={{ gridTemplateColumns: '1fr 1fr' }}>
          <select className="fx-input" aria-label="Last known good point" value={good} onChange={(e) => setGood(e.target.value)} disabled={!may}><option value="">Oldest point is good</option>{st.points.map((p) => <option key={p.tag} value={p.tag}>{pointTitle(p).slice(0, 48)}</option>)}</select>
          <select className="fx-input" aria-label="Known bad point" value={bad} onChange={(e) => setBad(e.target.value)} disabled={!may}><option value="">The machine now is bad</option>{st.points.map((p) => <option key={p.tag} value={p.tag}>{pointTitle(p).slice(0, 48)}</option>)}</select>
        </div>
        <div style={{ marginTop: 14 }}><Button busy={busy === 'bisect'} disabled={!may || !test.trim() || st.points.length === 0} title={why ?? (st.points.length === 0 ? 'There are no rewind points to search.' : undefined)} onClick={() => setBis(true)}>Search</Button></div>
        {busy === 'bisect' ? <p className="fx-muted" role="status">Restoring and testing states. This can take a minute or more.</p> : null}
        {verdict ? (
          <div style={{ marginTop: 14 }}>
            <p><Pill tone="warn">first bad command</Pill> <code className="fx-mono">{verdict.culprit.command ?? '(no command recorded)'}</code></p>
            <p className="fx-muted">It ran after point {verdict.culprit.ran_after}, {ago(verdict.culprit.at)}. Checked {verdict.tested.length} state{verdict.tested.length === 1 ? '' : 's'} in {(verdict.ms / 1000).toFixed(1)} s; the session was put back.</p>
            <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>State</th><th>Point</th><th>Test</th></tr></thead><tbody>{verdict.tested.map((t, i) => <tr key={i}><td>{t.state}</td><td className="fx-mono">{t.tag}</td><td><Pill tone={t.passed ? 'ok' : 'bad'}>{t.passed ? 'passed' : `failed (exit ${t.exit_code ?? '?'})`}</Pill></td></tr>)}</tbody></table></div>
          </div>
        ) : null}
      </Card>
      <Confirm
        open={!!undo}
        title="Put the session back?"
        body={undo ? <>The whole machine returns to how it was just before <code className="fx-mono">{st.points[undo.idx]?.command ?? st.points[undo.idx]?.tag}</code>. Files, installed packages{st.points[undo.idx]?.memory ? ' and running programs' : ''} changed since are lost, and {droppedBy(st.points, undo.idx)} newer rewind point{droppedBy(st.points, undo.idx) === 1 ? '' : 's'} {droppedBy(st.points, undo.idx) === 1 ? 'is' : 'are'} dropped. Take a checkpoint first if you may want today's state.</> : null}
        expect="undo"
        action="Go back"
        busy={busy === 'undo'}
        onConfirm={doUndo}
        onClose={() => setUndo(null)}
      />
      <Confirm open={bis} title="Restore the session several times?" body={<>The search restores this session to earlier points and runs <code className="fx-mono">{test}</code> at each. Programs running in it are interrupted while it works. It ends with the session back as it is now.</>} action="Start the search" danger={false} busy={busy === 'bisect'} onConfirm={() => void doBisect()} onClose={() => setBis(false)} />
      <Sheet open={!!branchAt} title="Start sessions from this point" onClose={() => setBranchAt(null)}>
        <p className="fx-muted">Starts new sessions from how this one was at that point, and leaves this session as it is. Use it to ask what would have happened if a command had not run. The new sessions count against this session's budget.</p>
        <Field label="How many sessions" hint="1 to 32.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={count} onChange={(e) => setCount(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Field label="Machine identity" hint="Best effort gives each copy its own host name and keys where it can; unique insists; preserve keeps them identical.">{(i) => (
          <select id={i} className="fx-input" value={identity} onChange={(e) => setIdentity(e.target.value)}><option value="best-effort">Best effort</option><option value="unique">Unique</option><option value="preserve">Preserve</option></select>
        )}</Field>
        <Err text={problem} />
        <Button variant="primary" busy={busy === 'branch'} onClick={() => void doBranch()}>Start</Button>
      </Sheet>
    </>
  );
}

/* ---------------------------------------------------------------- timeline */
interface Trajectory { session: { id: string; agent: string; backend: string; state: string; created_at: string }; steps: Step[] }
interface Artifacts { changes?: { added?: string[]; modified?: string[]; deleted?: string[]; unchanged?: number } | null; note?: string | null; checkpoints: { tag: string; created_at: string }[]; children: string[]; execs: number; ledger_entries: number }

function TimelineSection({ id }: { id: string }) {
  const tj = usePoll(() => api.get<Trajectory>(`/v1/agents/sessions/${id}/trajectory`), 10000, [id]);
  const art = usePoll(() => api.get<Artifacts>(`/v1/agents/sessions/${id}/artifacts`), 15000, [id]);
  const [source, setSource] = useState('all');
  const [q, setQ] = useState('');
  const [more, setMore] = useState(false);
  const steps = filterSteps(tj.data?.steps ?? [], source, q).reverse();
  const shown = more ? steps : steps.slice(0, 120);
  const a = art.data;
  const changes = a?.changes;
  return (
    <>
      <Card title="What it produced">
        {art.loading && !a ? <Skeleton h={70} /> : art.error && !a ? <Err text={art.error.message} /> : a ? (
          <>
            <p className="fx-muted">{a.execs} command{a.execs === 1 ? '' : 's'} run · {a.ledger_entries} ledger entries · {a.checkpoints.length} checkpoint{a.checkpoints.length === 1 ? '' : 's'} · {a.children.length} fork{a.children.length === 1 ? '' : 's'}</p>
            {a.note ? <p className="fx-muted">{a.note}</p> : null}
            {changes ? (
              <div className="fx-table-wrap"><table className="fx-table"><tbody>
                {(['added', 'modified', 'deleted'] as const).map((k) => (changes[k] ?? []).slice(0, 40).map((p) => <tr key={k + p}><td><Pill tone={k === 'added' ? 'ok' : k === 'deleted' ? 'bad' : 'warn'}>{k}</Pill></td><td className="fx-mono">{p}</td></tr>))}
              </tbody></table>{(changes.added?.length ?? 0) + (changes.modified?.length ?? 0) + (changes.deleted?.length ?? 0) === 0 ? <p className="fx-muted">The workspace has not changed since it was set up.</p> : null}</div>
            ) : null}
            {a.children.length ? <p style={{ marginTop: 10 }}>Forks: {a.children.map((c) => <a key={c} className="fx-mono" href={`#/agents/${c}`} style={{ marginRight: 8 }}>{c.slice(0, 8)}</a>)}</p> : null}
          </>
        ) : null}
      </Card>
      <Card title="Timeline" action={<Segmented label="Source" value={source} onChange={setSource} options={[{ value: 'all', label: 'All' }, { value: 'ledger', label: 'Ledger' }, { value: 'vm', label: 'Machine' }]} />}>
        <p className="fx-muted">What the daemon recorded, in order: the API calls made for this session (ledger) and what the hypervisor saw (machine). It is not a transcript of the agent's reasoning, which FluxVM never sees.</p>
        <input className="fx-input" aria-label="Filter the timeline" placeholder="Filter, e.g. exec or git" value={q} onChange={(e) => setQ(e.target.value)} style={{ marginBottom: 12 }} />
        {tj.loading && !tj.data ? <Skeleton h={120} /> : tj.error && !tj.data ? <Err text={tj.error.message} /> : steps.length === 0 ? <EmptyState title="Nothing recorded" body={q || source !== 'all' ? 'No step matches this filter.' : 'Everything done in the session is recorded here.'} /> : (
          <>
            <ul className="fx-feed">{shown.map((s) => <li key={s.seq}><Pill tone={stepTone(s)} dot={false} raw>{s.kind}</Pill><span className="fx-mono fx-muted">{detailText(s.detail)}</span><time>{s.source === 'vm' ? 'machine · ' : ''}{ago(s.ts)}</time></li>)}</ul>
            {steps.length > shown.length ? <Button size="sm" onClick={() => setMore(true)}>Show all {steps.length}</Button> : null}
          </>
        )}
      </Card>
    </>
  );
}

/* ------------------------------------------------------------------ replay */
interface Replayed { source: string; target: string; steps: ReplayStep[]; skipped: { kind: string; reason: string }[]; ran: number; failed: number; different_exit_code: number; not_run: number; stopped: string | null }
interface DryRun { dry_run: true; steps: { step: number; command: string; recorded_exit_code: number | null }[]; skipped: { ts: string; kind: string; reason: string }[] }

function ReplaySection({ id, notify }: { id: string; notify: Notify }) {
  const sessions = usePoll(async () => (await api.get<{ items: { id: string; agent: string; state: string }[] }>('/v1/agents/sessions')).items ?? [], 10000);
  const [target, setTarget] = useState('');
  const [stop, setStop] = useState(true);
  const [since, setSince] = useState('');
  const [until, setUntil] = useState('');
  const [dry, setDry] = useState<DryRun | null>(null);
  const [res, setRes] = useState<Replayed | null>(null);
  const [ask, setAsk] = useState(false);
  const [problem, setProblem] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const range = () => ({ ...(since ? { since: new Date(since).toISOString() } : {}), ...(until ? { until: new Date(until).toISOString() } : {}) });
  const list = async () => {
    setProblem('');
    const r = await run('dry', () => api.post<DryRun>(`/v1/agents/sessions/${id}/replay`, { dry_run: true, ...range() }));
    if (r.ok) { setDry(r.value); setRes(null); }
  };
  const go = async () => {
    setAsk(false);
    const r = await run('replay', () => api.post<Replayed>(`/v1/agents/sessions/${id}/replay`, { target, stop_on_failure: stop, ...range() }));
    if (r.ok) setRes(r.value);
  };
  const running = (sessions.data ?? []).filter((s) => s.state === 'running');
  return (
    <>
      <ReadOnlyNote />
      <Card title="Replay its commands">
        <p className="fx-muted">Runs the commands this session ran, in order, in another session, and tells you whether each ended the same way. Only commands are replayed: file writes, uploads, jobs and git steps are listed as skipped, because the ledger keeps what happened, not the content. The target's own policy, approvals and budget apply to every command.</p>
        <div className="fx-rule-form" style={{ gridTemplateColumns: '1fr 1fr' }}>
          <Field label="From (optional)">{(i) => <input id={i} className="fx-input" type="datetime-local" value={since} onChange={(e) => setSince(e.target.value)} />}</Field>
          <Field label="Until (optional)">{(i) => <input id={i} className="fx-input" type="datetime-local" value={until} onChange={(e) => setUntil(e.target.value)} />}</Field>
        </div>
        <div style={{ marginTop: 10 }}><WriteButton busy={busy === 'dry'} onClick={() => void list()}>Show what would run</WriteButton></div>
        {dry ? (
          <div style={{ marginTop: 14 }}>
            {dry.steps.length === 0 ? <p className="fx-muted">No commands in that range.</p> : <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>#</th><th>Command</th><th>Exited</th></tr></thead><tbody>{dry.steps.map((s) => <tr key={s.step}><td>{s.step}</td><td className="fx-mono">{s.command}</td><td className="fx-muted">{s.recorded_exit_code ?? '—'}</td></tr>)}</tbody></table></div>}
            {dry.skipped.length ? <details style={{ marginTop: 10 }}><summary className="fx-muted">{dry.skipped.length} recorded action{dry.skipped.length === 1 ? '' : 's'} cannot be replayed</summary><ul>{dry.skipped.map((s, i) => <li key={i}><b>{s.kind}</b>: <span className="fx-muted">{s.reason}</span></li>)}</ul></details> : null}
          </div>
        ) : null}
      </Card>
      <Card title="Run the replay">
        <Field label="Run them in" hint="The session that receives the commands. It must be running.">{(i) => (
          <select id={i} className="fx-input" value={target} disabled={!may} onChange={(e) => setTarget(e.target.value)}>
            <option value="">Choose a session</option>
            {running.map((s) => <option key={s.id} value={s.id}>{s.agent} · {s.id.slice(0, 8)}{s.id === id ? ' (this one)' : ''}</option>)}
          </select>
        )}</Field>
        <label className="fx-check"><input type="checkbox" checked={stop} disabled={!may} onChange={(e) => setStop(e.target.checked)} /> Stop at the first command that fails</label>
        <div style={{ marginTop: 14 }}><Button variant="primary" busy={busy === 'replay'} disabled={!may || !target || !dry || dry.steps.length === 0} title={why ?? (!dry ? 'Press Show what would run first.' : undefined)} onClick={() => setAsk(true)}>Run the replay</Button></div>
        <Err text={problem} />
        {res ? (
          <div style={{ marginTop: 14 }}>
            <p><Pill tone={res.failed || res.stopped ? 'warn' : 'ok'}>{res.ran} ran</Pill> {res.failed} failed · {res.different_exit_code} ended differently{res.not_run ? ` · ${res.not_run} not run` : ''}{res.stopped ? ` · stopped: ${res.stopped}` : ''}</p>
            <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>#</th><th>Command</th><th>Result</th></tr></thead><tbody>{res.steps.map((s) => <tr key={s.step}><td>{s.step}</td><td className="fx-mono">{s.command}</td><td><Pill tone={replayTone(s)}>{s.status === 'ok' || s.status === 'failed' ? `exit ${s.exit_code ?? '?'} (was ${s.recorded_exit_code ?? '?'})` : s.status.replace('_', ' ')}</Pill>{s.reason ? <div className="fx-muted" style={{ fontSize: 12 }}>{s.reason}</div> : null}</td></tr>)}</tbody></table></div>
          </div>
        ) : null}
      </Card>
      <Confirm open={ask} title="Run these commands?" body={<>{dry?.steps.length ?? 0} command{dry?.steps.length === 1 ? '' : 's'} will run in session <code className="fx-mono">{target.slice(0, 8)}</code>, changing files and state there. A checkpoint of the target first lets you undo it.</>} expect="replay" action="Run the replay" busy={busy === 'replay'} onConfirm={() => void go()} onClose={() => setAsk(false)} />
    </>
  );
}

/* ----------------------------------------------------------------- promote */
interface Promoted { applied: boolean; into: string; plan_id: string; checkpoint?: string; changes?: { path: string; kind: string }[]; skipped_conflicts?: { path: string; reason: string }[]; note?: string; plan?: PromotionPlan }
interface PlanReply { into: string; plan_id: string; plan: PromotionPlan; not_carried?: { memory_and_processes?: string } }

function PromoteSection({ id, session, notify }: { id: string; session: SessionLite; notify: Notify }) {
  const [plan, setPlan] = useState<PlanReply | null>(null);
  const [skip, setSkip] = useState(false);
  const [paths, setPaths] = useState('');
  const [done, setDone] = useState<Promoted | null>(null);
  const [ask, setAsk] = useState(false);
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  if (!session.parent) return <Card title="Promote changes"><EmptyState title="Not a fork" body="Promoting copies the workspace changes of a forked session back into the session it was forked from. This session has no parent." /></Card>;
  const list = paths.split(/[\n,]/).map((p) => p.trim()).filter(Boolean);
  const body = (extra: object) => ({ ...(list.length ? { paths: list } : {}), ...extra });
  const review = async () => {
    const r = await run('plan', () => api.post<PlanReply>(`/v1/agents/sessions/${id}/promote`, body({ dry_run: true })));
    if (r.ok) { setPlan(r.value); setDone(null); }
  };
  const apply = async () => {
    setAsk(false);
    const r = await run('apply', () => api.post<Promoted>(`/v1/agents/sessions/${id}/promote`, body({ plan_id: plan?.plan_id, skip_conflicts: skip })), 'Changes promoted');
    if (r.ok) { setDone(r.value); setPlan(null); }
  };
  const p = plan?.plan;
  return (
    <>
      <ReadOnlyNote />
      <Card title="Promote into the parent">
        <p className="fx-muted">Copies what this fork changed in its workspace into <a href={`#/agents/${session.parent}`} className="fx-mono">{session.parent.slice(0, 8)}</a>. A three-way comparison finds the changes; a file the parent also changed is a conflict and is never overwritten. The parent gets a disk checkpoint first, so it can be undone. Memory and running programs are not carried over.</p>
        <Field label="Only these paths (optional)" hint="One per line or comma separated, absolute and inside the workspace.">{(i) => <textarea id={i} className="fx-input fx-mono" rows={2} value={paths} disabled={!may} onChange={(e) => { setPaths(e.target.value); setPlan(null); }} />}</Field>
        <Button variant="primary" busy={busy === 'plan'} disabled={!may} title={why} onClick={() => void review()}>Review the changes</Button>
      </Card>
      {p ? (
        <Card title="The plan" action={<Pill tone={p.conflicts.length ? 'warn' : 'ok'}>{planWords(p)}</Pill>}>
          {p.apply.length === 0 && p.conflicts.length === 0 ? <p className="fx-muted">Nothing to promote: the fork has no changes the parent lacks.</p> : null}
          <div className="fx-table-wrap"><table className="fx-table"><tbody>
            {p.apply.map((c) => <tr key={'a' + c.path}><td><Pill tone={c.kind === 'deleted' ? 'bad' : c.kind === 'added' ? 'ok' : 'warn'}>{c.kind}</Pill></td><td className="fx-mono">{c.path}</td></tr>)}
            {p.conflicts.map((c) => <tr key={'c' + c.path}><td><Pill tone="bad">conflict</Pill></td><td className="fx-mono">{c.path}<div className="fx-muted" style={{ fontSize: 12 }}>{c.reason}</div></td></tr>)}
          </tbody></table></div>
          {p.conflicts.length ? <label className="fx-check"><input type="checkbox" checked={skip} onChange={(e) => setSkip(e.target.checked)} /> Apply the clean changes and leave the {p.conflicts.length} conflicting file{p.conflicts.length === 1 ? '' : 's'} alone. Without this, nothing is applied.</label> : null}
          <div style={{ marginTop: 14 }}><Button variant="primary" disabled={!may || p.apply.length === 0 || (p.conflicts.length > 0 && !skip)} title={why ?? (p.conflicts.length > 0 && !skip ? 'There are conflicts: tick the box above, or resolve them in the parent.' : undefined)} onClick={() => setAsk(true)}>Promote {p.apply.length} change{p.apply.length === 1 ? '' : 's'}</Button></div>
        </Card>
      ) : null}
      {done ? (
        <Card title="Promoted">
          <p><Pill tone="ok">{done.changes?.length ?? 0} applied</Pill> {done.checkpoint ? <>Undo with the parent's checkpoint <span className="fx-mono">{done.checkpoint}</span>.</> : done.note}</p>
          {(done.skipped_conflicts ?? []).length ? <p className="fx-muted">Left alone because of conflicts: {done.skipped_conflicts!.map((c) => c.path).join(', ')}</p> : null}
        </Card>
      ) : null}
      <Confirm open={ask} title="Promote into the parent?" body={<>{p?.apply.length ?? 0} file change{p?.apply.length === 1 ? '' : 's'} will be written into the parent session. The parent is checkpointed just before, so you can restore it.</>} expect="promote" action="Promote" busy={busy === 'apply'} onConfirm={() => void apply()} onClose={() => setAsk(false)} />
    </>
  );
}
