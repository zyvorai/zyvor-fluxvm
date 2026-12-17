// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Git in an agent session's workspace: status, diff, log, commit and a new branch. Each call runs git in the guest, so the guest image
// needs git; when it is missing or the folder is not a repository, the daemon says so and the page shows that text.
import { useState } from 'react';
import { Card, Field, Pill, Button, EmptyState, Skeleton, api, usePoll, ago } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type GitEntry, branchProblem, diffLines, gitTone, gitWord, pathProblem } from '../lib/agentSession';
import { Err, ReadOnlyNote, useBusy, useMay } from './agentUi';

interface Status { repo: string; branch: string; clean: boolean; entries: GitEntry[] }
interface Commit { commit: string; author: string; date: string; subject: string }

export function GitSection({ id, notify }: { id: string; notify: Notify }) {
  const [repo, setRepo] = useState('');
  const [applied, setApplied] = useState('');
  const q = applied ? `repo=${encodeURIComponent(applied)}` : '';
  const status = usePoll(() => api.get<Status>(`/v1/agents/sessions/${id}/git/status?${q}`), 20000, [id, applied]);
  const log = usePoll(async () => (await api.get<{ commits: Commit[] }>(`/v1/agents/sessions/${id}/git/log?limit=20&${q}`)).commits ?? [], 30000, [id, applied]);
  const [staged, setStaged] = useState(false);
  const [dpath, setDpath] = useState('');
  const [diff, setDiff] = useState<{ diff: string; truncated: boolean } | null>(null);
  const [derr, setDerr] = useState('');
  const [msg, setMsg] = useState('');
  const [all, setAll] = useState(true);
  const [branch, setBranch] = useState('');
  const [problem, setProblem] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const refresh = async () => { await Promise.all([status.refresh(), log.refresh()]); };
  const showDiff = async (path = dpath, st = staged) => {
    setDerr('');
    const bad = path ? (path.startsWith('/') ? 'Use a path relative to the repository.' : pathProblem('/' + path)) : '';
    if (bad) return setDerr(bad);
    const dq = new URLSearchParams();
    if (st) dq.set('staged', 'true');
    if (path) dq.set('path', path);
    if (applied) dq.set('repo', applied);
    const r = await run('diff', () => api.get<{ diff: string; truncated: boolean }>(`/v1/agents/sessions/${id}/git/diff?${dq.toString()}`));
    if (r.ok) setDiff(r.value);
  };
  const commit = async () => {
    const r = await run('commit', () => api.post<{ commit: string }>(`/v1/agents/sessions/${id}/git/commit`, { message: msg.trim(), all, ...(applied ? { repo: applied } : {}) }));
    if (r.ok) { notify(`Committed ${r.value.commit.slice(0, 8)}`); setMsg(''); setDiff(null); await refresh(); }
  };
  const mkBranch = async () => {
    const p = branchProblem(branch.trim());
    setProblem(p);
    if (p) return;
    const r = await run('branch', () => api.post(`/v1/agents/sessions/${id}/git/branch`, { name: branch.trim(), ...(applied ? { repo: applied } : {}) }), `Switched to new branch ${branch.trim()}`);
    if (r.ok) { setBranch(''); await refresh(); }
  };
  const st = status.data;
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Repository" action={<Button size="sm" onClick={() => void refresh()}>Refresh</Button>}>
        <Field label="Folder" hint="Empty uses the session's workspace.">{(i) => <input id={i} className="fx-input fx-mono" value={repo} placeholder="/workspace" onChange={(e) => setRepo(e.target.value)} onBlur={() => setApplied(repo.trim())} onKeyDown={(e) => e.key === 'Enter' && setApplied(repo.trim())} />}</Field>
        {status.loading && !st ? <Skeleton h={80} /> : status.error && !st ? <Err text={status.error.message} /> : st ? (
          <>
            <p><span className="fx-mono">{st.branch || 'detached'}</span> {st.clean ? <Pill tone="ok">clean</Pill> : <Pill tone="warn">{st.entries.length} change{st.entries.length === 1 ? '' : 's'}</Pill>}</p>
            {st.entries.length === 0 ? <p className="fx-muted">Nothing to commit.</p> : (
              <div className="fx-table-wrap"><table className="fx-table"><tbody>{st.entries.map((e) => (
                <tr key={e.path} className="is-clickable" onClick={() => { setDpath(e.path); void showDiff(e.path); }}>
                  <td className="fx-mono">{e.path}{e.from ? <span className="fx-muted"> (from {e.from})</span> : null}</td>
                  <td><Pill tone={gitTone(e)}>{gitWord(e)}</Pill></td>
                </tr>))}</tbody></table></div>
            )}
          </>
        ) : null}
      </Card>
      <Card title="Changes">
        <div className="fx-rule-form" style={{ gridTemplateColumns: '1fr auto auto' }}>
          <input className="fx-input fx-mono" aria-label="File to compare" placeholder="Whole repository, or a file such as src/main.rs" value={dpath} onChange={(e) => setDpath(e.target.value)} />
          <label className="fx-check" style={{ margin: 0 }}><input type="checkbox" checked={staged} onChange={(e) => setStaged(e.target.checked)} /> Staged only</label>
          <Button busy={busy === 'diff'} onClick={() => void showDiff()}>Show changes</Button>
        </div>
        <Err text={derr} />
        {diff ? (diff.diff.trim() === '' ? <p className="fx-muted" style={{ marginTop: 10 }}>No differences.</p> : (
          <>
            {diff.truncated ? <p className="fx-muted" style={{ marginTop: 10 }}>The diff is long; the daemon cut it at 256 KiB.</p> : null}
            <pre className="fx-code" style={{ marginTop: 10, maxHeight: 360, overflow: 'auto' }}>{diffLines(diff.diff).map((l, i) => <span key={i} className={`fx-diff-${l.kind}`} style={{ display: 'block', color: l.kind === 'add' ? 'var(--accent-green, #3fb950)' : l.kind === 'del' ? '#ff9f9a' : l.kind === 'hunk' ? 'var(--apple-blue, #6cb2ff)' : undefined }}>{l.text || ' '}</span>)}</pre>
          </>
        )) : <p className="fx-muted" style={{ marginTop: 10 }}>Choose a changed file above, or press Show changes.</p>}
      </Card>
      <Card title="Commit">
        <Field label="Message" hint="At most 4000 characters.">{(i) => <input id={i} className="fx-input" value={msg} disabled={!may} title={why} onChange={(e) => setMsg(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && msg.trim() && !busy && void commit()} />}</Field>
        <label className="fx-check"><input type="checkbox" checked={all} disabled={!may} onChange={(e) => setAll(e.target.checked)} /> Stage every change first (git add -A). Untick to commit only what is already staged.</label>
        <div style={{ marginTop: 14 }}><Button variant="primary" busy={busy === 'commit'} disabled={!may || !msg.trim() || (st?.clean ?? false)} title={why ?? (st?.clean ? 'There is nothing to commit.' : undefined)} onClick={() => void commit()}>Commit</Button></div>
      </Card>
      <Card title="New branch">
        <Field label="Name" hint="Creates the branch and switches to it (git switch -c).">{(i) => <input id={i} className="fx-input fx-mono" value={branch} disabled={!may} title={why} onChange={(e) => setBranch(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && void mkBranch()} />}</Field>
        <Err text={problem} />
        <div style={{ marginTop: 14 }}><Button busy={busy === 'branch'} disabled={!may || !branch.trim()} title={why} onClick={() => void mkBranch()}>Create and switch</Button></div>
      </Card>
      <Card title="History" className="fx-span">
        {log.loading && !log.data ? <Skeleton h={80} /> : log.error && !log.data ? <p className="fx-muted">{log.error.message}</p> : (log.data ?? []).length === 0 ? <EmptyState title="No commits yet" body="Commits made in this repository appear here." /> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Commit</th><th>Message</th><th>Author</th><th>When</th></tr></thead>
            <tbody>{(log.data ?? []).map((c) => <tr key={c.commit}><td className="fx-mono">{c.commit.slice(0, 8)}</td><td>{c.subject}</td><td className="fx-muted">{c.author}</td><td className="fx-muted">{ago(c.date)}</td></tr>)}</tbody></table></div>
        )}
      </Card>
    </div>
  );
}
