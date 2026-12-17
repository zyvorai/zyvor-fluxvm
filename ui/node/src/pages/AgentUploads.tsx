// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Resumable uploads into an agent session: the browser sends a file in 4 MiB chunks, the daemon assembles them in the guest and
// checks the size (and the SHA-256, when asked) before the file appears. An interrupted upload stays open and can be continued
// with the same file, or abandoned.
import { useRef, useState } from 'react';
import { Upload } from 'lucide-react';
import { Button, Card, Field, Meter, Pill, EmptyState, Skeleton, ago, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { UPLOAD_CHUNK, UPLOAD_MAX, chunkPlan, filePathProblem, fmtBytes, sha256Hex } from '../lib/agentSession';
import { Confirm, Err, ReadOnlyNote, useBusy, useMay } from './agentUi';

interface UploadRec { id: string; path: string; size: number; sha256?: string; received: number; parts: number; state: 'open' | 'complete' | string; created_at: string; completed_at?: string }
const HASH_MAX = 256 * 1024 * 1024;

export function UploadsSection({ id, notify }: { id: string; notify: Notify }) {
  const list = usePoll(async () => (await api.get<{ items: UploadRec[] }>(`/v1/agents/sessions/${id}/uploads`)).items ?? [], 4000, [id]);
  const [file, setFile] = useState<File | null>(null);
  const [dest, setDest] = useState('');
  const [verify, setVerify] = useState(true);
  const [prog, setProg] = useState<{ id: string; sent: number; total: number; phase: string } | null>(null);
  const [err, setErr] = useState('');
  const [abort, setAbort] = useState<UploadRec | null>(null);
  const cancel = useRef(false);
  const resumeFor = useRef<UploadRec | null>(null);
  const picker = useRef<HTMLInputElement>(null);
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const items = [...(list.data ?? [])].sort((a, b) => b.created_at.localeCompare(a.created_at));

  const send = async (u: UploadRec, f: File) => {
    cancel.current = false;
    let from = u.received;
    for (const c of chunkPlan(f.size, UPLOAD_CHUNK, from)) {
      if (cancel.current) { setProg(null); notify('Paused. It stays open; continue it with the same file.'); return false; }
      const body = f.slice(c.offset, c.offset + c.length);
      try {
        await api.put(`/v1/agents/sessions/${id}/uploads/${u.id}?offset=${c.offset}`, undefined, { raw: body });
      } catch (e) {
        // The daemon says where it is when the offsets disagree; take its word and carry on from there.
        const now = await api.get<UploadRec>(`/v1/agents/sessions/${id}/uploads/${u.id}`).catch(() => null);
        if (!now || now.received === c.offset) throw e;
        from = now.received;
        return send({ ...u, received: from }, f);
      }
      setProg({ id: u.id, sent: c.offset + c.length, total: f.size, phase: 'Sending' });
    }
    return true;
  };
  const finish = async (u: UploadRec) => {
    setProg((p) => (p ? { ...p, phase: 'Verifying and moving into place' } : p));
    await api.post(`/v1/agents/sessions/${id}/uploads/${u.id}/complete`, {});
  };
  const start = async () => {
    if (!file) return;
    const bad = filePathProblem(dest);
    if (bad) return setErr(bad);
    if (file.size < 1) return setErr('The file is empty. Use the Files tab to create an empty file.');
    if (file.size > UPLOAD_MAX) return setErr('The file is larger than 2 GiB, the most an upload can carry.');
    setErr('');
    const r = await run('up', async () => {
      let sha: string | undefined;
      if (verify && file.size <= HASH_MAX) {
        setProg({ id: '', sent: 0, total: file.size, phase: 'Computing SHA-256' });
        sha = await sha256Hex(await file.arrayBuffer());
      }
      const u = await api.post<UploadRec>(`/v1/agents/sessions/${id}/uploads`, { path: dest.trim(), size: file.size, ...(sha ? { sha256: sha } : {}) });
      setProg({ id: u.id, sent: 0, total: file.size, phase: 'Sending' });
      void list.refresh();
      if (await send(u, file)) await finish(u);
      return u;
    });
    setProg(null);
    if (r.ok) { notify(`Uploaded ${dest.trim()}`); setFile(null); setDest(''); }
    await list.refresh();
  };
  const resume = async (f: File) => {
    const u = resumeFor.current;
    resumeFor.current = null;
    if (!u) return;
    if (f.size !== u.size) return setErr(`That file is ${f.size.toLocaleString()} bytes; this upload expects ${u.size.toLocaleString()}. Pick the same file.`);
    setErr('');
    const r = await run('up', async () => {
      const cur = await api.get<UploadRec>(`/v1/agents/sessions/${id}/uploads/${u.id}`);
      setProg({ id: u.id, sent: cur.received, total: cur.size, phase: 'Sending' });
      if (await send(cur, f)) await finish(cur);
    }, `Uploaded ${u.path}`);
    setProg(null);
    if (!r.ok) setErr('');
    await list.refresh();
  };
  const doAbort = async () => {
    if (!abort) return;
    const r = await run('abort', () => api.del(`/v1/agents/sessions/${id}/uploads/${abort.id}`), 'Upload abandoned');
    if (r.ok) { setAbort(null); await list.refresh(); }
  };
  const uploading = busy === 'up';
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Upload a file">
        <p className="fx-muted">Sent in 4 MiB pieces, so a large file or a dropped connection is fine: an unfinished upload can be continued below. Up to 2 GiB.</p>
        <Field label="File">{(i) => <input id={i} ref={picker} className="fx-input" type="file" disabled={!may || uploading} title={why} onChange={(e) => { const f = e.target.files?.[0] ?? null; setFile(f); if (f && !dest) setDest('/workspace/' + f.name); }} />}</Field>
        <Field label="Put it at" hint="A path inside the session, such as /workspace/data.csv.">{(i) => <input id={i} className="fx-input fx-mono" value={dest} disabled={!may || uploading} onChange={(e) => setDest(e.target.value)} />}</Field>
        <label className="fx-check"><input type="checkbox" checked={verify} disabled={!may || uploading} onChange={(e) => setVerify(e.target.checked)} /> Verify with SHA-256 {file && file.size > HASH_MAX ? '(not for files over 256 MiB; the size is still checked)' : '(the guest compares it before the file appears)'}</label>
        <div className="fx-row-actions" style={{ justifyContent: 'flex-start', marginTop: 14 }}>
          <Button variant="primary" busy={uploading} disabled={!may || !file || !dest.trim()} title={why} onClick={() => void start()}><Upload size={14} />Upload{file ? ` ${fmtBytes(file.size)}` : ''}</Button>
          {uploading && prog?.phase === 'Sending' ? <Button onClick={() => { cancel.current = true; }}>Pause</Button> : null}
        </div>
        <Err text={err} />
        {prog ? <div style={{ marginTop: 14 }}><p className="fx-muted">{prog.phase}{prog.total ? ` · ${fmtBytes(prog.sent)} of ${fmtBytes(prog.total)}` : ''}</p><Meter value={prog.total ? (prog.sent / prog.total) * 100 : 0} label="Upload progress" tone="info" /></div> : null}
      </Card>
      <Card title="Uploads">
        {list.loading && !list.data ? <Skeleton h={80} /> : list.error && !list.data ? <Err text={list.error.message} /> : items.length === 0 ? <EmptyState title="No uploads" body="Uploads you start here, or an agent starts through the API, are listed with how far they got." /> : (
          <div className="fx-table-wrap"><table className="fx-table">
            <thead><tr><th>File</th><th>Progress</th><th>State</th><th>Started</th><th /></tr></thead>
            <tbody>{items.map((u) => (
              <tr key={u.id}>
                <td className="fx-mono" style={{ minWidth: 150, overflowWrap: 'anywhere' }}>{u.path}<div className="fx-muted" style={{ fontSize: 12 }}>{fmtBytes(u.size)}{u.sha256 ? ' · checksum set' : ''}</div></td>
                <td style={{ minWidth: 110 }}>{u.state === 'complete' ? <span className="fx-muted">{fmtBytes(u.size)}</span> : <><Meter value={(u.received / u.size) * 100} label={`${u.path} progress`} tone="info" /><span className="fx-muted" style={{ fontSize: 12 }}>{fmtBytes(u.received)} of {fmtBytes(u.size)}</span></>}</td>
                <td><Pill tone={u.state === 'complete' ? 'ok' : 'warn'}>{u.state === 'complete' ? 'complete' : 'open'}</Pill></td>
                <td className="fx-muted">{ago(u.created_at)}</td>
                <td><span className="fx-row-actions">
                  {u.state !== 'complete' ? <Button size="sm" disabled={!may || uploading} title={why} onClick={() => { resumeFor.current = u; const i = document.getElementById('fx-resume-pick') as HTMLInputElement | null; if (i) { i.value = ''; i.click(); } }}>Continue</Button> : null}
                  {u.state !== 'complete' ? <Button size="sm" variant="ghost" disabled={!may} title={why} onClick={() => setAbort(u)}>Abandon</Button> : null}
                </span></td>
              </tr>))}</tbody></table></div>
        )}
        <input id="fx-resume-pick" type="file" hidden aria-label="Choose the file to continue" onChange={(e) => { const f = e.target.files?.[0]; if (f) void resume(f); }} />
      </Card>
      <Confirm open={!!abort} title="Abandon this upload?" body={<>The {fmtBytes(abort?.received)} sent so far of <code className="fx-mono">{abort?.path}</code> are deleted in the guest. Nothing was written to the destination.</>} action="Abandon upload" busy={busy === 'abort'} onConfirm={doAbort} onClose={() => setAbort(null)} />
    </div>
  );
}
