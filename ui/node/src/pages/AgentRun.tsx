// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Run a command in an agent session and keep what came back: exit code, output and how long it took, for every run in this
// visit. A command that matches one of the session's "ask" rules is held for an approval; the page shows the request and
// lets an admin approve it and run it again from the same place.
import { useState } from 'react';
import { Card, Field, Pill, ApiError, Button, api } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type ExecResult, execFailure, execTone } from '../lib/exec';
import { approvalIdFrom, secondsProblem } from '../lib/agentSession';
import { Err, ReadOnlyNote, useBusy, useMay } from './agentUi';

interface Run { n: number; at: number; command: string; ms: number; res?: ExecResult; error?: string }
interface Held { id: string; command: string; timeout?: number }

export function RunSection({ id, notify }: { id: string; notify: Notify }) {
  const [cmd, setCmd] = useState('');
  const [timeout, setTimeoutS] = useState('60');
  const [runs, setRuns] = useState<Run[]>([]);
  const [sel, setSel] = useState<number | null>(null);
  const [held, setHeld] = useState<Held | null>(null);
  const [problem, setProblem] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const record = (r: Omit<Run, 'n'>) => setRuns((x) => [{ ...r, n: (x[0]?.n ?? 0) + 1 }, ...x].slice(0, 25));
  const exec = async (command: string, approval?: string) => {
    const p = secondsProblem(timeout, 3600);
    if (p) return setProblem(p);
    setProblem('');
    const started = Date.now();
    try {
      const res = await api.post<ExecResult>(`/v1/agents/sessions/${id}/exec`, { command, timeout_seconds: Number(timeout), ...(approval ? { approval_id: approval } : {}) });
      setHeld(null);
      const bad = execFailure(res);
      record({ at: started, command, ms: Date.now() - started, ...(bad ? { error: bad } : { res }) });
      setSel(null);
    } catch (e) {
      const aid = e instanceof ApiError && e.status === 428 ? approvalIdFrom(e.message) : null;
      if (aid) return setHeld({ id: aid, command });
      record({ at: started, command, ms: Date.now() - started, error: (e as Error).message });
    }
  };
  const go = () => cmd.trim() && run('run', () => exec(cmd.trim()));
  const approveAndRun = async () => {
    if (!held) return;
    const r = await run('approve', () => api.post(`/v1/agents/sessions/${id}/approvals/${held.id}/approve`, {}), 'Approved');
    if (r.ok) await run('run', () => exec(held.command, held.id));
  };
  const deny = async () => {
    if (!held) return;
    const r = await run('deny', () => api.post(`/v1/agents/sessions/${id}/approvals/${held.id}/deny`, {}), 'Denied');
    if (r.ok) setHeld(null);
  };
  const shown = runs.find((r) => r.n === (sel ?? runs[0]?.n));
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Run a command" action={<span className="fx-muted">Recorded in the session's activity</span>}>
        <p className="fx-muted">Runs under the session's policy: its allow and ask rules, budget and confinement all apply, exactly as for the agent.</p>
        <Field label="Command">{(i) => <input id={i} className="fx-input fx-mono" value={cmd} placeholder="ls -la /workspace" disabled={!may} title={why} onChange={(e) => setCmd(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && !busy && go()} />}</Field>
        <Field label="Give up after (seconds)" hint="1 to 3600.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={timeout} disabled={!may} onChange={(e) => setTimeoutS(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Button variant="primary" busy={busy === 'run'} disabled={!may || !cmd.trim()} title={why} onClick={go}>Run</Button>
        <Err text={problem} />
      </Card>
      {held ? (
        <Card title="This command needs an approval">
          <p>An “ask” rule of this session holds <code className="fx-mono">{held.command}</code> until an operator decides.</p>
          <div className="fx-row-actions" style={{ justifyContent: 'flex-start' }}>
            <Button variant="primary" busy={busy === 'approve' || busy === 'run'} disabled={!may} title={why} onClick={approveAndRun}>Approve and run</Button>
            <Button busy={busy === 'deny'} disabled={!may} title={why} onClick={deny}>Deny</Button>
            <Button onClick={() => setHeld(null)}>Not now</Button>
          </div>
        </Card>
      ) : null}
      <Card title="Runs">
        {runs.length === 0 ? <p className="fx-muted">Nothing run yet. Each command you run here is listed with its exit code and output.</p> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Command</th><th>Result</th><th>Took</th></tr></thead>
            <tbody>{runs.map((r) => (
              <tr key={r.n} className="is-clickable" onClick={() => setSel(r.n)} aria-selected={r.n === shown?.n}>
                <td className="fx-mono">{r.command}</td>
                <td>{r.error ? <Pill tone="bad">failed</Pill> : <Pill tone={execTone(r.res!)}>exit {r.res!.exit_code ?? '?'}</Pill>}</td>
                <td className="fx-muted">{r.ms < 1000 ? `${r.ms} ms` : `${(r.ms / 1000).toFixed(1)} s`}</td>
              </tr>))}</tbody></table></div>
        )}
        {shown ? (
          <div style={{ marginTop: 14 }}>
            <p className="fx-muted">Output of <code className="fx-mono">{shown.command}</code></p>
            <Err text={shown.error ?? ''} />
            {shown.res?.stdout ? <pre className="fx-code" style={{ marginTop: 8 }}>{shown.res.stdout}</pre> : null}
            {shown.res?.stderr ? <pre className="fx-code fx-code-err" style={{ marginTop: 8 }}>{shown.res.stderr}</pre> : null}
            {shown.res && !shown.res.stdout && !shown.res.stderr ? <p className="fx-muted">The command printed nothing.</p> : null}
            {shown.res?.output_truncated ? <p className="fx-muted">The output was cut at the session's output limit.</p> : null}
          </div>
        ) : null}
      </Card>
    </div>
  );
}
