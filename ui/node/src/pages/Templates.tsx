// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Copy, FileText, Play } from 'lucide-react';
import { Button, Card, EmptyState, Hero, Pill, Sheet, Skeleton, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { useRole } from '../lib/role';
import { filterTemplates, kindWord, needsWord, runWords, templatesPath, type Template, type TemplateDetail, type TemplateGallery } from '../lib/templates';

/** One-command stacks built into fluxctl: pick one, start it, copy the same thing as a terminal command. */
export function TemplatesPage({ notify }: { notify: Notify }) {
  const poll = usePoll(() => api.get<TemplateGallery>(templatesPath), 60000);
  const { busy, run } = useAct(notify);
  const { canChange, why } = useRole();
  const [q, setQ] = useState('');
  const [look, setLook] = useState<{ t: Template; detail: TemplateDetail | null; error: string } | null>(null);
  const [ask, setAsk] = useState<Template | null>(null);
  const [startError, setStartError] = useState('');
  const [started, setStarted] = useState<{ t: Template; output: unknown } | null>(null);
  const view = async (t: Template) => {
    setLook({ t, detail: null, error: '' });
    try { setLook({ t, detail: await api.get<TemplateDetail>(`/v1/stack-templates/${encodeURIComponent(t.name)}`), error: '' }); } catch (e) { setLook({ t, detail: null, error: (e as Error).message }); }
  };
  const start = async (t: Template) => {
    setStartError('');
    try {
      const output = await api.post<unknown>(`/v1/stack-templates/${encodeURIComponent(t.name)}/run`, {});
      setAsk(null);
      setStarted({ t, output });
    } catch (e) { setStartError((e as Error).message); }
  };
  const copy = (cmd: string) => navigator.clipboard.writeText(cmd).then(() => notify('Copied: ' + cmd), () => notify('Copy blocked by the browser', 'bad'));
  const shown = filterTemplates(poll.data?.templates ?? [], q);
  return (
    <>
      <Hero eyebrow="Templates" title="A running stack," accent="in one command." lede="Postgres, Redis, a mail catcher, nginx on k3s. Each is a plain file you can read first. The same as fluxctl templates run." />
      {!poll.data ? (
        poll.loading ? <Skeleton /> : <EmptyState title="Could not load the templates" body="This daemon may be older than this page. In a terminal: fluxctl templates ls" />
      ) : (
        <>
          <p><input className="fx-input" value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search templates" aria-label="Search templates" /></p>
          {shown.length === 0 ? <EmptyState title="No template matches" body="Clear the search to see them all." /> : (
            <div className="fx-grid">
              {shown.map((t) => (
                <Card key={t.name} title={t.title} action={<Pill tone="idle">{kindWord(t.kind)}</Pill>}>
                  <p>{t.summary}</p>
                  <p className="fx-muted">{needsWord(t.kind)}</p>
                  <p className="fx-muted">After it starts: {t.after}</p>
                  <p>
                    <Button size="sm" disabled={!canChange} title={canChange ? undefined : why} onClick={() => (setStartError(''), setAsk(t))}><Play size={14} /> Start</Button>{' '}
                    <Button size="sm" variant="ghost" aria-label={`Read the file of ${t.title}`} title="Read the file before starting" onClick={() => void view(t)}><FileText size={14} /> Read file</Button>{' '}
                    <Button size="sm" variant="ghost" aria-label={`Copy ${t.run}`} title={t.run} onClick={() => void copy(t.run)}><Copy size={14} /> Copy as fluxctl</Button>
                  </p>
                </Card>
              ))}
            </div>
          )}
          {!canChange ? <p className="fx-muted" role="status">{why}</p> : null}
          <p className="fx-muted">Start needs an admin token. It runs <code className="fx-mono">fluxctl templates run NAME</code> on the machine that runs the daemon; the file is written to ~/.local/share/fluxvm/templates/NAME/ so you can read or edit it.</p>
        </>
      )}
      <Sheet open={!!look} title={look ? `${look.t.title}: the file` : ''} onClose={() => setLook(null)}>
        {look ? (
          <>
            {look.error ? <p className="fx-error" role="alert">{look.error}</p> : !look.detail ? <Skeleton h={120} /> : <pre className="fx-code" aria-label="Template file">{look.detail.file}</pre>}
            <div className="fx-actions"><Button onClick={() => setLook(null)}>Close</Button></div>
          </>
        ) : null}
      </Sheet>
      <Sheet open={!!ask} title={ask ? `Start ${ask.title}` : ''} onClose={() => setAsk(null)}>
        {ask ? (
          <>
            <p>{runWords(ask)}</p>
            <p className="fx-muted">{needsWord(ask.kind)} Read the file first if you want to see exactly what it starts.</p>
            {startError ? <p className="fx-error" role="alert">{startError}</p> : null}
            <div className="fx-actions"><Button variant="primary" busy={busy === ask.name} onClick={() => void run(ask.name, () => start(ask))}>Start</Button><Button onClick={() => setAsk(null)}>Cancel</Button></div>
          </>
        ) : null}
      </Sheet>
      <Sheet open={!!started} title={started ? `${started.t.title} started` : ''} onClose={() => setStarted(null)}>
        {started ? (
          <>
            <p>{started.t.after}</p>
            <pre className="fx-code" aria-label="What fluxctl reported">{typeof started.output === 'string' ? started.output : JSON.stringify(started.output as object, null, 2)}</pre>
            <div className="fx-actions"><Button onClick={() => setStarted(null)}>Close</Button></div>
          </>
        ) : null}
      </Sheet>
    </>
  );
}
