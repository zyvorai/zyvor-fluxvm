// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Files of an agent session: browse, read, edit and save a text file, read a big file a slice at a time with its SHA-256,
// download, create and delete (typed confirmation). Every change is written to the session's activity ledger by the daemon.
import { useEffect, useState } from 'react';
import { ArrowUp, FileText, FilePlus, Folder, Trash2 } from 'lucide-react';
import { Button, Card, Field, Skeleton, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { baseName, download, fromBase64, isAbsPath } from '../lib/exec';
import { filePathProblem, fmtBytes, joinPath, parentPath, topLevelPath, toB64Utf8, utf8Text } from '../lib/agentSession';
import { Confirm, Err, ReadOnlyNote, useBusy, useMay } from './agentUi';

interface FEntry { name: string; type: string; size?: number; mtime?: number | null }
const EDIT_MAX = 256 * 1024;
const SLICE = 64 * 1024;

export function FilesTab({ id, live, notify, root = '/workspace' }: { id: string; live: boolean; notify: Notify; root?: string }) {
  const [path, setPath] = useState(root);
  const [text, setText] = useState(root);
  const [open, setOpen] = useState<{ path: string; size?: number; fresh?: boolean } | null>(null);
  const [del, setDel] = useState<{ path: string; dir: boolean } | null>(null);
  const [newName, setNewName] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  const list = usePoll(async () => api.get<{ entries?: FEntry[] }>(`/v1/agents/sessions/${id}/files?path=${encodeURIComponent(path)}`).catch((e: Error) => ({ entries: [] as FEntry[], error: e.message })), 8000, [id, path]);
  const data = list.data as { entries?: FEntry[]; error?: string } | null;
  const go = (p: string) => { setPath(p); setText(p); setOpen(null); };
  if (!live) return <Card title="Files"><p className="fx-muted">The session is not running, so its files cannot be read.</p></Card>;
  const rows = [...(data?.entries ?? [])].sort((a, b) => (a.type === 'dir' ? 0 : 1) - (b.type === 'dir' ? 0 : 1) || a.name.localeCompare(b.name));
  const startNew = () => {
    const p = joinPath(path, newName.trim());
    const bad = filePathProblem(p);
    if (!newName.trim() || bad) return notify(bad || 'Give the file a name.', 'bad');
    setOpen({ path: p, fresh: true });
    setNewName('');
  };
  const remove = async () => {
    if (!del) return;
    const rec = del.dir ? '&recursive=true' : '';
    const r = await run('del', () => api.del(`/v1/agents/sessions/${id}/files?path=${encodeURIComponent(del.path)}${rec}`), `Deleted ${baseName(del.path)}`);
    if (r.ok) { setDel(null); if (open?.path.startsWith(del.path)) setOpen(null); await list.refresh(); }
  };
  return (
    <div className="fx-grid">
      <ReadOnlyNote />
      <Card title="Files" action={<Button size="sm" onClick={() => go(parentPath(path))}><ArrowUp size={14} />Up</Button>}>
        <input className="fx-input fx-mono" aria-label="Path" value={text} onChange={(e) => setText(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && isAbsPath(text) && go(text)} style={{ marginBottom: 12 }} />
        {list.loading && !data ? <Skeleton h={90} /> : data?.error ? <Err text={data.error} /> : rows.length === 0 ? <p className="fx-muted">This folder is empty.</p> : (
          <div className="fx-table-wrap"><table className="fx-table"><tbody>{rows.map((e) => {
            const full = joinPath(path, e.name);
            return (
              <tr key={e.name} className="is-clickable" onClick={() => (e.type === 'dir' ? go(full) : setOpen({ path: full, size: e.size }))}>
                <td>{e.type === 'dir' ? <Folder size={14} style={{ verticalAlign: -2, marginRight: 8 }} /> : <FileText size={14} style={{ verticalAlign: -2, marginRight: 8 }} />}{e.name}</td>
                <td className="fx-muted">{e.type === 'dir' ? '' : fmtBytes(e.size)}</td>
                <td><span className="fx-row-actions"><Button size="sm" variant="ghost" aria-label={`Delete ${e.name}`} disabled={!may} title={why} onClick={(ev) => { ev.stopPropagation(); setDel({ path: full, dir: e.type === 'dir' }); }}><Trash2 size={14} /></Button></span></td>
              </tr>
            );
          })}</tbody></table></div>
        )}
        <div className="fx-rule-form" style={{ gridTemplateColumns: '1fr auto', marginTop: 14 }}>
          <input className="fx-input fx-mono" aria-label="New file name" placeholder="new-file.txt" value={newName} disabled={!may} title={why} onChange={(e) => setNewName(e.target.value)} onKeyDown={(e) => e.key === 'Enter' && startNew()} />
          <Button disabled={!may || !newName.trim()} title={why} onClick={startNew}><FilePlus size={14} />New file</Button>
        </div>
      </Card>
      {open ? <FileView key={open.path + (open.fresh ? 'n' : '')} id={id} file={open} notify={notify} onClose={() => setOpen(null)} onSaved={() => void list.refresh()} onDelete={() => setDel({ path: open.path, dir: false })} /> : null}
      <Confirm
        open={!!del}
        title={del?.dir ? 'Delete this folder and everything in it?' : 'Delete this file?'}
        body={<>This removes <code className="fx-mono">{del?.path}</code> from the session{del?.dir ? ', with everything inside it' : ''}. It cannot be undone from here{`; `}a rewind point or checkpoint can bring it back.{del && topLevelPath(del.path) ? ' The daemon refuses top-level paths such as /etc.' : ''}</>}
        expect={del ? baseName(del.path) : undefined}
        action="Delete"
        busy={busy === 'del'}
        onConfirm={remove}
        onClose={() => setDel(null)}
      />
    </div>
  );
}

function FileView({ id, file, notify, onClose, onSaved, onDelete }: { id: string; file: { path: string; size?: number; fresh?: boolean }; notify: Notify; onClose: () => void; onSaved: () => void; onDelete: () => void }) {
  const big = !file.fresh && (file.size ?? 0) > EDIT_MAX;
  const [state, setState] = useState<'loading' | 'ready' | 'binary' | 'error'>(file.fresh || big ? 'ready' : 'loading');
  const [content, setContent] = useState('');
  const [orig, setOrig] = useState('');
  const [mode, setMode] = useState<number | undefined>();
  const [err, setErr] = useState('');
  const { busy, run } = useBusy(notify);
  const { may, why } = useMay();
  useEffect(() => {
    if (file.fresh || big) return;
    let live = true;
    api.get<{ content_base64: string; mode?: number }>(`/v1/agents/sessions/${id}/files/content?path=${encodeURIComponent(file.path)}`).then((r) => {
      if (!live) return;
      setMode(r.mode);
      const t = utf8Text(r.content_base64);
      if (t == null) setState('binary');
      else (setContent(t), setOrig(t), setState('ready'));
    }).catch((e: Error) => live && (setErr(e.message), setState('error')));
    return () => { live = false; };
  }, [id, file.path, file.fresh, big]);
  const save = async () => {
    const bad = filePathProblem(file.path);
    if (bad) return setErr(bad);
    setErr('');
    const r = await run('save', () => api.put(`/v1/agents/sessions/${id}/files/content`, { path: file.path, content_base64: toB64Utf8(content), ...(mode ? { mode } : {}) }), `Saved ${baseName(file.path)}`);
    if (r.ok) { setOrig(content); onSaved(); }
  };
  const dl = async () => {
    const r = await run('dl', () => api.get<{ content_base64: string }>(`/v1/agents/sessions/${id}/files/content?path=${encodeURIComponent(file.path)}`));
    if (r.ok) download(baseName(file.path), fromBase64(r.value.content_base64));
  };
  const dirty = content !== orig || !!file.fresh;
  return (
    <Card title={<span className="fx-mono" style={{ overflowWrap: 'anywhere' }}>{file.path}</span>} action={<Button size="sm" onClick={onClose}>Close</Button>}>
      {state === 'loading' ? <Skeleton h={160} /> : state === 'error' ? <Err text={err} /> : big ? <BigFile id={id} path={file.path} size={file.size ?? 0} /> : state === 'binary' ? <p className="fx-muted">This file is not text, so it cannot be edited here. You can download it.</p> : (
        <>
          <Field label={file.fresh ? 'New file contents' : 'Contents'} hint={dirty ? 'Unsaved changes.' : 'Saved.'}>{(i) => <textarea id={i} className="fx-input fx-mono" rows={14} spellCheck={false} readOnly={!may} value={content} onChange={(e) => setContent(e.target.value)} style={{ width: '100%', resize: 'vertical' }} />}</Field>
          <Err text={err} />
        </>
      )}
      <div className="fx-row-actions" style={{ justifyContent: 'flex-start', marginTop: 12 }}>
        {state === 'ready' && !big ? <Button variant="primary" busy={busy === 'save'} disabled={!may || !dirty} title={why} onClick={save}>Save</Button> : null}
        {!file.fresh ? <Button busy={busy === 'dl'} onClick={dl}>Download</Button> : null}
        {!file.fresh ? <Button variant="danger" disabled={!may} title={why} onClick={onDelete}>Delete</Button> : null}
      </div>
    </Card>
  );
}

interface Range { size: number; offset: number; length: number; eof: boolean; sha256?: string | null; content_base64: string }
/** A file too big to edit: read a slice at a time (the daemon's ranged read), and verify its SHA-256 on demand. */
function BigFile({ id, path, size }: { id: string; path: string; size: number }) {
  const [offset, setOffset] = useState(0);
  const [slice, setSlice] = useState<Range | null>(null);
  const [sum, setSum] = useState('');
  const [err, setErr] = useState('');
  const [loading, setLoading] = useState(false);
  const read = async (at: number, checksum = false) => {
    setLoading(true);
    setErr('');
    try {
      const sumQ = checksum ? '&checksum=true' : '';
      const r = await api.get<Range>(`/v1/agents/sessions/${id}/files/range?path=${encodeURIComponent(path)}&offset=${at}&length=${checksum ? 1 : SLICE}${sumQ}`);
      if (checksum) setSum(r.sha256 ?? 'The guest did not return a checksum.');
      else (setSlice(r), setOffset(at));
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setLoading(false);
    }
  };
  const shown = slice ? new TextDecoder('utf-8').decode(fromBase64(slice.content_base64)) : '';
  return (
    <div>
      <p className="fx-muted">This file is {fmtBytes(size)}, too big to edit here. Read it {fmtBytes(SLICE)} at a time, or download it.</p>
      <div className="fx-row-actions" style={{ justifyContent: 'flex-start', flexWrap: 'wrap' }}>
        <Button size="sm" busy={loading} onClick={() => read(0)}>Read the start</Button>
        <Button size="sm" disabled={!slice || offset === 0 || loading} onClick={() => read(Math.max(0, offset - SLICE))}>Previous</Button>
        <Button size="sm" disabled={!slice || slice.eof || loading} onClick={() => read(offset + SLICE)}>Next</Button>
        <Button size="sm" disabled={loading} onClick={() => read(0, true)}>Compute SHA-256</Button>
      </div>
      <Err text={err} />
      {sum ? <p className="fx-mono" style={{ overflowWrap: 'anywhere' }}>sha256 {sum}</p> : null}
      {slice ? <><p className="fx-muted" style={{ marginTop: 10 }}>Bytes {slice.offset.toLocaleString()} to {(slice.offset + slice.length).toLocaleString()} of {slice.size.toLocaleString()}{slice.eof ? ' (end of file)' : ''}</p><pre className="fx-code" style={{ maxHeight: 320, overflow: 'auto' }}>{shown}</pre></> : null}
    </div>
  );
}
