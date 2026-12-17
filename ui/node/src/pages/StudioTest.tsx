// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Copy, Download, Play, Square } from 'lucide-react';
import { ApiError, Button, Card, EmptyState, Hero, Pill, api, useRoute } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useClusterHealth } from '../lib/shared';
import { HttpError, PROBES, SELFTEST_PREFIX, WRITE_PLAN, cleanupLeftovers, report, runProbes, runWrite, summary, type Http, type Result, type Status } from '../lib/studioTest';

const wrap = async <T,>(f: () => Promise<T>): Promise<T> => {
  try { return await f(); } catch (e) { throw e instanceof ApiError ? new HttpError(e.status, e.message) : e; }
};
export const liveHttp: Http = {
  get: (p) => wrap(() => api.get(p)),
  post: (p, b) => wrap(() => api.post(p, b)),
  del: (p) => wrap(() => api.del(p)),
};

const TONE: Record<Status, 'ok' | 'warn' | 'bad' | 'idle'> = { pass: 'ok', warn: 'warn', fail: 'bad', skipped: 'idle' };
const WORD: Record<Status, string> = { pass: 'Pass', warn: 'Warn', fail: 'Fail', skipped: 'Skipped' };
const VERSION_KEY = 'fluxvm.selftest.version';
const FAILS_KEY = 'fluxvm.selftest.fails';

/** One quiet, read-only pass the first time a new daemon version is seen: a failure shows as a toast that links here. */
function useQuietSelfTest(notify: Notify, enabled: boolean) {
  const health = useClusterHealth();
  const version = health.data?.machines.find((m) => m.local)?.version ?? health.data?.machines[0]?.version ?? null;
  const done = useRef(false);
  useEffect(() => {
    if (!enabled || !version || done.current) return;
    done.current = true;
    try { if (localStorage.getItem(VERSION_KEY) === version) return; } catch { return; }
    void runProbes(liveHttp, { concurrency: 1 }).then((rs) => {
      const s = summary(rs);
      try { localStorage.setItem(VERSION_KEY, version); localStorage.setItem(FAILS_KEY, String(s.fail)); } catch { /* private mode */ }
      if (s.fail) notify(`Self-test: ${s.fail} route${s.fail === 1 ? '' : 's'} did not answer as Studio expects. Open Self-test.`, 'bad');
    }).catch(() => undefined);
  }, [enabled, version, notify]);
}

/** Renders nothing; mounted only while signed in. */
export function QuietSelfTest({ notify }: { notify: Notify }) { useQuietSelfTest(notify, true); return null; }

export function StudioTestPage({ notify }: { notify: Notify }) {
  const route = useRoute();
  const health = useClusterHealth();
  const version = health.data?.machines.find((m) => m.local)?.version ?? null;
  const [results, setResults] = useState<Result[]>([]);
  const [running, setRunning] = useState<'' | 'read' | 'write' | 'clean'>('');
  const [write, setWrite] = useState(false);
  const [admin, setAdmin] = useState<boolean | null>(null);
  const [note, setNote] = useState('');
  const ac = useRef<AbortController | null>(null);

  useEffect(() => {
    // `POST /v1/egress/check` is admin-only and changes nothing: a 403 means this token cannot run the write phase.
    api.post('/v1/egress/check', { host: 'selftest.invalid' }).then(() => setAdmin(true), (e) => setAdmin(!(e instanceof ApiError && e.status === 403)));
  }, []);

  const push = useCallback((r: Result) => setResults((p) => [...p.filter((x) => !(x.id === r.id && x.area === r.area)), r]), []);
  const runRead = useCallback(async () => {
    ac.current = new AbortController(); setRunning('read'); setResults((p) => p.filter((r) => r.area === 'Write phase')); setNote('');
    try { await runProbes(liveHttp, { signal: ac.current.signal, onResult: push }); } finally { setRunning(''); }
  }, [push]);
  const runW = async () => {
    ac.current = new AbortController(); setRunning('write'); setNote('');
    try { await runWrite(liveHttp, { signal: ac.current.signal, onResult: push }); } finally { setRunning(''); }
  };
  const clean = async () => {
    setRunning('clean');
    try {
      const r = await cleanupLeftovers(liveHttp);
      setNote(r.deleted.length ? `Deleted ${r.deleted.length} leftover machine${r.deleted.length === 1 ? '' : 's'}: ${r.deleted.join(', ')}. ${r.kept} other machine${r.kept === 1 ? ' was' : 's were'} left alone.` : `No ${SELFTEST_PREFIX}* machines found. ${r.kept} other machine${r.kept === 1 ? ' was' : 's were'} left alone.`);
      if (r.errors.length) notify(r.errors.join('; '), 'bad');
    } catch (e) { setNote(`Could not list machines: ${(e as Error).message}`); } finally { setRunning(''); }
  };
  useEffect(() => { if (route.query.get('run') === '1') void runRead(); /* once per visit */ // eslint-disable-line react-hooks/exhaustive-deps
  }, []);

  const rep = useMemo(() => report(results, { version: version ?? undefined }), [results, version]);
  const s = summary(results);
  const areas = [...new Set([...PROBES.map((p) => p.area), ...results.map((r) => r.area)])];
  const copy = () => navigator.clipboard.writeText(JSON.stringify(rep, null, 2)).then(() => notify('Report copied (tokens and cookies are redacted)'), () => notify('Copy blocked by the browser', 'bad'));
  const download = () => {
    const a = document.createElement('a');
    a.href = URL.createObjectURL(new Blob([JSON.stringify(rep, null, 2)], { type: 'application/json' }));
    a.download = `studio-selftest-${new Date().toISOString().replace(/[:.]/g, '-')}.json`; a.click(); URL.revokeObjectURL(a.href);
  };

  return (
    <>
      <Hero eyebrow="Self-test" title="Does Studio work" accent="against this daemon?" lede="Reads each route Studio uses (nothing is changed), checks the answer has the fields the pages read, how long it took, and that the page code can digest it." />
      <div className="fx-section" style={{ display: 'flex', gap: 8, flexWrap: 'wrap', alignItems: 'center' }}>
        <Button variant="primary" onClick={() => void runRead()} busy={running === 'read'} data-testid="run-selftest"><Play size={14} aria-hidden /> Run self-test</Button>
        {running && <Button onClick={() => ac.current?.abort()}><Square size={14} aria-hidden /> {running === 'write' ? 'Abort (still cleans up)' : 'Stop'}</Button>}
        <Button onClick={copy} disabled={!results.length}><Copy size={14} aria-hidden /> Copy report</Button>
        <Button onClick={download} disabled={!results.length}><Download size={14} aria-hidden /> Download JSON</Button>
        <span role="status" aria-live="polite" data-testid="selftest-summary">
          {results.length ? <><Pill tone="ok">{s.pass} pass</Pill> <Pill tone="warn">{s.warn} warn</Pill> <Pill tone={s.fail ? 'bad' : 'idle'}>{s.fail} fail</Pill> <Pill tone="idle">{s.skipped} skipped</Pill></> : <span className="fx-muted">Not run yet.</span>}
        </span>
      </div>
      {!results.length ? <EmptyState title="Nothing run yet" body="Press Run self-test. It makes about 25 read-only requests, at most two at a time, and none while the tab is hidden by the browser's throttling." /> : areas.map((a) => {
        const rows = results.filter((r) => r.area === a);
        if (!rows.length) return null;
        return (
          <div className="fx-section" key={a}>
            <Card title={a}>
              <div className="fx-table-wrap">
                <table className="fx-table">
                  <caption className="fx-sr">{a} probes</caption>
                  <thead><tr><th scope="col">Route</th><th scope="col">Result</th><th scope="col">Time</th><th scope="col">Detail</th></tr></thead>
                  <tbody>
                    {rows.map((r) => (
                      <tr key={r.id} data-status={r.status}>
                        <td><code className="fx-mono">{r.path}</code></td>
                        <td><Pill tone={TONE[r.status]}>{WORD[r.status]}</Pill></td>
                        <td className="fx-mono">{r.ms == null ? '–' : `${r.ms} ms`}</td>
                        <td>{r.field && <code className="fx-mono">{r.field}</code>} {r.detail}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </Card>
          </div>
        );
      })}
      {admin ? (
        <div className="fx-section">
          <Card title="Write phase (optional)">
            <p className="fx-muted">Changes things on this daemon, so it is off unless you turn it on. It only ever touches machines named <code className="fx-mono">{SELFTEST_PREFIX}*</code>.</p>
            <ol>{WRITE_PLAN.map((p) => <li key={p}>{p}</li>)}</ol>
            <p><label><input type="checkbox" checked={write} onChange={(e) => setWrite(e.target.checked)} /> I understand: create and delete a throwaway machine on this daemon</label></p>
            <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap' }}>
              <Button variant="danger" disabled={!write || !!running} onClick={() => void runW()} busy={running === 'write'}>Run write phase</Button>
              <Button disabled={!!running} onClick={() => void clean()} busy={running === 'clean'}>Clean up leftovers</Button>
            </div>
            {note && <p role="status">{note}</p>}
          </Card>
        </div>
      ) : admin === false ? <p className="fx-muted">The write phase needs an admin token, so it is hidden for this one.</p> : null}
    </>
  );
}
