// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Who and what may reach into an agent session or a sandbox: approvals the agent is waiting on, credential grants (the
// sandbox's secret broker: the guest never sees the value) and, for sessions, expiring scoped tokens. A token is shown once,
// when it is minted; a grant's secret value is write-only and never read back.
import { useState } from 'react';
import { Plus, Trash2 } from 'lucide-react';
import { Button, Card, EmptyState, Field, Pill, Sheet, Skeleton, ago, api, left, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { TOKEN_DEFAULT_OPS, TOKEN_OPS, secondsProblem } from '../lib/agentSession';
import { Confirm, Err, ReadOnlyNote, ShowOnce, useBusy, useMay } from './agentUi';

/* --------------------------------------------------------------- approvals */
interface Approval { id: string; kind: string; summary: string; matched?: string; state: string; requested_at?: string; expires_at?: string; decided_by?: string; note?: string }
const aTone = (s: string) => (s === 'pending' ? 'warn' : s === 'approved' || s === 'consumed' ? 'ok' : s === 'denied' ? 'bad' : 'idle') as 'warn' | 'ok' | 'bad' | 'idle';

export function ApprovalsTab({ id, notify }: { id: string; notify: Notify }) {
  const list = usePoll(async () => (await api.get<{ items: Approval[] }>(`/v1/agents/sessions/${id}/approvals`)).items ?? [], 3000, [id]);
  const [ask, setAsk] = useState<{ a: Approval; verb: 'approve' | 'deny' } | null>(null);
  const [note, setNote] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const decide = async () => {
    if (!ask) return;
    const body = note.trim() ? { note: note.trim() } : {};
    const r = ask.verb === 'approve'
      ? await run('d', () => api.post(`/v1/agents/sessions/${id}/approvals/${ask.a.id}/approve`, body), 'Approved. The agent can repeat its request.')
      : await run('d', () => api.post(`/v1/agents/sessions/${id}/approvals/${ask.a.id}/deny`, body), 'Denied');
    if (r.ok) { setAsk(null); setNote(''); await list.refresh(); }
  };
  const rows = list.data ?? [];
  return (
    <Card title="Approvals">
      <ReadOnlyNote />
      <p className="fx-muted">When the agent runs a command that matches one of the session's “ask” rules, it waits here for you. An approval is good for one repeat of that request and expires on its own.</p>
      {list.loading && !list.data ? <Skeleton h={80} /> : list.error && !list.data ? <Err text={list.error.message} /> : rows.length === 0 ? <p className="fx-muted">No approvals requested.</p> : (
        <div className="fx-table-wrap"><table className="fx-table">
          <thead><tr><th>Request</th><th>Rule</th><th>State</th><th>Asked</th><th /></tr></thead>
          <tbody>{rows.map((a) => (
            <tr key={a.id}>
              <td><span className="fx-mono">{a.summary}</span><div className="fx-muted" style={{ fontSize: 12 }}>{a.kind}{a.decided_by ? ` · ${a.state} by ${a.decided_by}` : ''}{a.note ? ` · “${a.note}”` : ''}</div></td>
              <td className="fx-mono fx-muted">{a.matched ?? '—'}</td>
              <td><Pill tone={aTone(a.state)}>{a.state}</Pill></td>
              <td className="fx-muted">{a.requested_at ? ago(a.requested_at) : '—'}</td>
              <td>{a.state === 'pending' ? <span className="fx-row-actions"><Button size="sm" variant="primary" disabled={!may} title={why} onClick={() => setAsk({ a, verb: 'approve' })}>Approve</Button><Button size="sm" disabled={!may} title={why} onClick={() => setAsk({ a, verb: 'deny' })}>Deny</Button></span> : null}</td>
            </tr>))}</tbody></table></div>
      )}
      <Confirm
        open={!!ask}
        title={ask?.verb === 'approve' ? 'Approve this request?' : 'Deny this request?'}
        body={<>{ask?.verb === 'approve' ? 'The agent may run' : 'The agent will be refused'} <code className="fx-mono">{ask?.a.summary}</code>. <Field label="Note (optional)">{(i) => <input id={i} className="fx-input" value={note} onChange={(e) => setNote(e.target.value)} placeholder="Why" />}</Field></>}
        action={ask?.verb === 'approve' ? 'Approve' : 'Deny'}
        danger={ask?.verb !== 'approve'}
        busy={busy === 'd'}
        onConfirm={() => void decide()}
        onClose={() => setAsk(null)}
      />
    </Card>
  );
}

/* ------------------------------------------------------------------ grants */
export interface Grant { id: string; secret_ref: string; hosts: string[]; methods?: string[]; paths?: string[]; created_at?: string; expires_at?: string; bound?: boolean }
export interface GrantBody { secret_ref: string; value?: string; hosts: string[]; ttl_seconds: number; methods?: string[]; paths?: string[] }

/** The grants of one session or sandbox. The caller supplies the four calls so each keeps its own literal route. */
export function GrantsPanel({ what, scope, load, create, revoke, revokeAll, notify }: {
  what: 'session' | 'sandbox';
  /** The id of the session or sandbox; the list is read again when it changes. */
  scope: string;
  load: () => Promise<Grant[]>;
  create: (b: GrantBody) => Promise<unknown>;
  revoke: (id: string) => Promise<unknown>;
  revokeAll: () => Promise<unknown>;
  notify: Notify;
}) {
  const grants = usePoll(load, 6000, [scope]);
  const [open, setOpen] = useState(false);
  const [ref, setRef] = useState('');
  const [value, setValue] = useState('');
  const [hosts, setHosts] = useState('');
  const [methods, setMethods] = useState('');
  const [paths, setPaths] = useState('');
  const [ttl, setTtl] = useState('600');
  const [problem, setProblem] = useState('');
  const [one, setOne] = useState<Grant | null>(null);
  const [all, setAll] = useState(false);
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const list = grants.data ?? [];
  const mk = async () => {
    const hs = hosts.split(',').map((h) => h.trim()).filter(Boolean);
    const p = !ref.trim() ? 'Name the secret.' : hs.length === 0 ? 'Give at least one host.' : secondsProblem(ttl, 31_536_000);
    setProblem(p);
    if (p) return;
    const split = (s: string) => s.split(',').map((x) => x.trim()).filter(Boolean);
    const r = await run('new', () => create({ secret_ref: ref.trim(), ...(value ? { value } : {}), hosts: hs, ttl_seconds: Number(ttl), ...(methods.trim() ? { methods: split(methods).map((m) => m.toUpperCase()) } : {}), ...(paths.trim() ? { paths: split(paths) } : {}) }), 'Grant created');
    if (r.ok) { setOpen(false); setValue(''); setRef(''); setHosts(''); setMethods(''); setPaths(''); await grants.refresh(); }
  };
  const doOne = async () => {
    if (!one) return;
    const r = await run('one', () => revoke(one.id), 'Grant revoked');
    if (r.ok) { setOne(null); await grants.refresh(); }
  };
  const doAll = async () => {
    const r = await run('all', () => revokeAll(), 'Every grant revoked');
    if (r.ok) { setAll(false); await grants.refresh(); }
  };
  return (
    <>
      <Card title="Credential grants" action={<span className="fx-row-actions"><Button size="sm" variant="primary" disabled={!may} title={why} onClick={() => setOpen(true)}><Plus size={14} />New grant</Button><Button size="sm" disabled={!may || list.length === 0} title={why} onClick={() => setAll(true)}>Revoke all</Button></span>}>
        <ReadOnlyNote />
        <p className="fx-muted">Lets the {what} call named hosts with a secret it never sees: the egress proxy adds it to matching requests. A grant ends with the {what}, expires on its own, and its secret value is never shown again.</p>
        {grants.loading && !grants.data ? <Skeleton h={70} /> : grants.error && !grants.data ? <Err text={grants.error.message} /> : list.length === 0 ? <EmptyState title="No grants" body={`This ${what} holds no credentials.`} /> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Secret</th><th>Hosts</th><th>Limits</th><th>Expires</th><th /></tr></thead>
            <tbody>{list.map((g) => (
              <tr key={g.id}>
                <td>{g.secret_ref}{g.bound === false ? <div><Pill tone="warn">not bound to an address yet</Pill></div> : null}</td>
                <td className="fx-mono">{g.hosts.join(', ')}</td>
                <td className="fx-muted">{[g.methods?.length ? g.methods.join('/') : 'any method', g.paths?.length ? g.paths.join(' ') : 'any path'].join(' · ')}</td>
                <td className="fx-muted">{left(g.expires_at)}</td>
                <td><span className="fx-row-actions"><Button size="sm" variant="ghost" aria-label={`Revoke the ${g.secret_ref} grant`} disabled={!may} title={why} onClick={() => setOne(g)}><Trash2 size={14} /></Button></span></td>
              </tr>))}</tbody></table></div>
        )}
      </Card>
      <Sheet open={open} title="New credential grant" onClose={() => setOpen(false)}>
        <Field label="Secret name">{(i) => <input id={i} className="fx-input" autoFocus value={ref} onChange={(e) => setRef(e.target.value)} placeholder="github" />}</Field>
        <Field label="Secret value" hint="Write-only: sent once, never shown again. Leave empty to read FLUXVM_SECRET_<NAME> from the host.">{(i) => <input id={i} className="fx-input" type="password" autoComplete="off" value={value} onChange={(e) => setValue(e.target.value)} />}</Field>
        <Field label="Hosts" hint="Comma separated; a host or a domain suffix.">{(i) => <input id={i} className="fx-input" value={hosts} onChange={(e) => setHosts(e.target.value)} placeholder="api.github.com" />}</Field>
        <Field label="Methods (optional)" hint="Comma separated, e.g. GET, POST. Empty allows any.">{(i) => <input id={i} className="fx-input" value={methods} onChange={(e) => setMethods(e.target.value)} />}</Field>
        <Field label="Paths (optional)" hint="Comma separated, * matches any run. Empty allows any.">{(i) => <input id={i} className="fx-input fx-mono" value={paths} onChange={(e) => setPaths(e.target.value)} placeholder="/repos/*" />}</Field>
        <Field label="Lifetime (seconds)">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={ttl} onChange={(e) => setTtl(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Err text={problem} />
        <div style={{ marginTop: 14 }}><Button variant="primary" busy={busy === 'new'} onClick={() => void mk()}>Create grant</Button></div>
      </Sheet>
      <Confirm open={!!one} title="Revoke this grant?" body={<>The {what} can no longer use <b>{one?.secret_ref}</b> for {one?.hosts.join(', ')}. Requests in flight may still finish.</>} action="Revoke" busy={busy === 'one'} onConfirm={() => void doOne()} onClose={() => setOne(null)} />
      <Confirm open={all} title="Revoke every grant?" body={<>All {list.length} grant{list.length === 1 ? '' : 's'} of this {what} end now. Anything it was fetching with those credentials will start failing.</>} expect="revoke all" action="Revoke all" busy={busy === 'all'} onConfirm={() => void doAll()} onClose={() => setAll(false)} />
    </>
  );
}

/* ------------------------------------------------------------------ tokens */
interface TokenRec { id: string; ops: string[]; label?: string | null; created_at: string; expires_at: string; revoked?: boolean }

export function TokensPanel({ id, live, notify }: { id: string; live: boolean; notify: Notify }) {
  const list = usePoll(async () => (await api.get<{ items: TokenRec[] }>(`/v1/agents/sessions/${id}/tokens`)).items ?? [], 8000, [id]);
  const [ops, setOps] = useState<string[]>(TOKEN_DEFAULT_OPS);
  const [ttl, setTtl] = useState('3600');
  const [label, setLabel] = useState('');
  const [problem, setProblem] = useState('');
  const [made, setMade] = useState<{ token: string; label: string } | null>(null);
  const [rev, setRev] = useState<TokenRec | null>(null);
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const mint = async () => {
    const p = ops.length === 0 ? 'Choose at least one thing the token may do.' : secondsProblem(ttl, 86_400) || (label.length > 100 ? 'The label is at most 100 characters.' : '');
    setProblem(p);
    if (p) return;
    const r = await run('mint', () => api.post<{ token: string; label?: string }>(`/v1/agents/sessions/${id}/tokens`, { ops, ttl_seconds: Number(ttl), ...(label.trim() ? { label: label.trim() } : {}) }));
    if (r.ok) { setMade({ token: r.value.token, label: label.trim() || 'The token' }); setLabel(''); await list.refresh(); }
  };
  const doRevoke = async () => {
    if (!rev) return;
    const r = await run('rev', () => api.del(`/v1/agents/sessions/${id}/tokens/${rev.id}`), 'Token revoked');
    if (r.ok) { setRev(null); await list.refresh(); }
  };
  const rows = [...(list.data ?? [])].sort((a, b) => b.created_at.localeCompare(a.created_at));
  const state = (t: TokenRec) => (t.revoked ? 'revoked' : new Date(t.expires_at).getTime() < Date.now() ? 'expired' : 'active');
  return (
    <>
      <Card title="Create a session token">
        <ReadOnlyNote />
        <p className="fx-muted">An expiring credential that works on this session only, for an agent or script that should do just some things in it. It can never create another token or approve its own requests. {live ? '' : 'The session is not running, so a token cannot be made for it.'}</p>
        <fieldset style={{ border: 0, padding: 0, margin: 0 }}>
          <legend className="fx-muted" style={{ padding: 0 }}>It may</legend>
          {TOKEN_OPS.map((o) => <label key={o.op} className="fx-check" style={{ marginTop: 6 }}><input type="checkbox" checked={ops.includes(o.op)} disabled={!may || !live} onChange={(e) => setOps(e.target.checked ? [...ops, o.op] : ops.filter((x) => x !== o.op))} /><span><b className="fx-mono">{o.op}</b> <span className="fx-muted">{o.what}</span></span></label>)}
        </fieldset>
        <Field label="Valid for (seconds)" hint="1 to 86400. Never longer than the session.">{(i) => <input id={i} className="fx-input" inputMode="numeric" value={ttl} disabled={!may || !live} onChange={(e) => setTtl(e.target.value.replace(/\D/g, ''))} />}</Field>
        <Field label="Label (optional)" hint="What it is for, to tell tokens apart.">{(i) => <input id={i} className="fx-input" value={label} disabled={!may || !live} onChange={(e) => setLabel(e.target.value)} />}</Field>
        <Button variant="primary" busy={busy === 'mint'} disabled={!may || !live} title={why} onClick={() => void mint()}>Create token</Button>
        <Err text={problem} />
        {made ? <div style={{ marginTop: 14 }}><ShowOnce label={`${made.label} (Authorization: Bearer ...)`} value={made.token} onDone={() => setMade(null)} /></div> : null}
      </Card>
      <Card title="Tokens">
        {list.loading && !list.data ? <Skeleton h={70} /> : list.error && !list.data ? <Err text={list.error.message} /> : rows.length === 0 ? <EmptyState title="No tokens" body="Tokens you create for this session are listed here. The secret itself is shown only when it is created." /> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>Token</th><th>May</th><th>State</th><th>Expires</th><th /></tr></thead>
            <tbody>{rows.map((t) => (
              <tr key={t.id}>
                <td>{t.label || <span className="fx-muted">no label</span>}<div className="fx-muted fx-mono" style={{ fontSize: 12 }}>{t.id.slice(0, 8)} · {ago(t.created_at)}</div></td>
                <td className="fx-mono" style={{ minWidth: 150, overflowWrap: 'anywhere' }}>{t.ops.join(', ')}</td>
                <td><Pill tone={state(t) === 'active' ? 'ok' : 'idle'}>{state(t)}</Pill></td>
                <td className="fx-muted">{left(t.expires_at)}</td>
                <td><span className="fx-row-actions">{state(t) === 'active' ? <Button size="sm" disabled={!may} title={why} onClick={() => setRev(t)}>Revoke</Button> : null}</span></td>
              </tr>))}</tbody></table></div>
        )}
      </Card>
      <Confirm open={!!rev} title="Revoke this token?" body={<>Anything using the token {rev?.label ? <b>{rev.label}</b> : null} stops working at once. This cannot be undone; make a new token if it is still needed.</>} action="Revoke token" busy={busy === 'rev'} onConfirm={() => void doRevoke()} onClose={() => setRev(null)} />
    </>
  );
}

/** The Access tab of a session: grants and tokens. */
export function AccessTab({ id, live, notify }: { id: string; live: boolean; notify: Notify }) {
  return (
    <div className="fx-grid">
      <GrantsPanel
        what="session"
        scope={id}
        notify={notify}
        load={async () => (await api.get<{ grants: Grant[] }>(`/v1/agents/sessions/${id}/grants`)).grants ?? []}
        create={(b) => api.post(`/v1/agents/sessions/${id}/grants`, b)}
        revoke={(g) => api.del(`/v1/agents/sessions/${id}/grants/${g}`)}
        revokeAll={() => api.del(`/v1/agents/sessions/${id}/grants`)}
      />
      <TokensPanel id={id} live={live} notify={notify} />
    </div>
  );
}
