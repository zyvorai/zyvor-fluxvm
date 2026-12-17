// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Copy } from 'lucide-react';
import { Button, Field, Sheet, api } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { BUILD_COMMAND, buildBody, buildProblems, buildSummary, emptyBuildDraft, type BuildDraft, type BuildResult } from '../lib/imageBuild';
import { nameProblem } from '../lib/images';
import { useRole } from '../lib/role';

type Step = 'form' | 'review' | 'building' | 'done';

/** Build a customised disk image on the node (`POST /v1/images/build`): form, a review of exactly what will run, a blocking build, then the result with a way to add it to the catalog. */
export function ImageBuildSheet({ open, onClose, notify, onAdded }: { open: boolean; onClose: () => void; notify: Notify; onAdded: () => void }) {
  const { canChange, why } = useRole();
  const [d, setD] = useState<BuildDraft>(emptyBuildDraft());
  const [step, setStep] = useState<Step>('form');
  const [touched, setTouched] = useState(false);
  const [error, setError] = useState('');
  const [result, setResult] = useState<BuildResult | null>(null);
  const [name, setName] = useState('');
  const [adding, setAdding] = useState(false);
  const p = buildProblems(d);
  const body = buildBody(d);
  const set = (k: keyof BuildDraft) => (v: string) => setD({ ...d, [k]: v });
  const shown = (k: string) => (touched ? p[k] : undefined);
  const text = (k: keyof BuildDraft, label: string, hint?: string, mono = false, placeholder?: string) => (
    <Field label={label} hint={hint}>{(id) => <><input id={id} className={`fx-input${mono ? ' fx-mono' : ''}`} value={d[k]} placeholder={placeholder} aria-invalid={!!shown(k)} onChange={(e) => set(k)(e.target.value)} />{shown(k) ? <span className="fx-error" role="alert">{p[k]}</span> : null}</>}</Field>
  );
  const close = () => { if (step === 'building') return; setStep('form'); setError(''); setTouched(false); setResult(null); onClose(); };
  const build = async () => {
    setStep('building');
    setError('');
    try {
      const r = await api.post<BuildResult>('/v1/images/build', body);
      setResult(r);
      setName('');
      setStep('done');
    } catch (e) {
      setError((e as Error).message);
      setStep('review');
    }
  };
  const add = async () => {
    if (!result) return;
    setAdding(true);
    try {
      await api.post('/v1/images/catalog', { name, source: result.output, format: result.format });
      notify(`${name} added to the catalog`);
      onAdded();
      close();
    } catch (e) { setError((e as Error).message); } finally { setAdding(false); }
  };
  return (
    <Sheet open={open} title="Build a disk image" onClose={close}>
      {step === 'form' ? (
        <>
          <p className="fx-muted">Start from a base image, customise it offline and write a new disk file on the node. Windows images and copying files in are done with <code className="fx-mono">{BUILD_COMMAND}</code>.</p>
          {text('source', 'Base image', 'An https:// URL or an absolute path on the node.', true, 'https://cloud-images.ubuntu.com/…/image.img')}
          {text('output', 'Write to', 'Absolute path on the node. An existing file is replaced.', true, '/var/lib/fluxvm/images/my-image.qcow2')}
          <div className="fx-grid">
            <Field label="Format">{(id) => <select id={id} className="fx-input" value={d.format} onChange={(e) => setD({ ...d, format: e.target.value as BuildDraft['format'] })}><option>qcow2</option><option>raw</option></select>}</Field>
            {text('size_gib', 'Grow to (GiB, optional)', 'Never shrinks the image.')}
          </div>
          {text('packages', 'Packages to install (optional)', 'Space or comma separated.')}
          <Field label="Commands to run (optional)" hint="One per line, run as root inside the image in order.">{(id) => <textarea id={id} className="fx-input fx-mono" rows={3} value={d.commands} onChange={(e) => set('commands')(e.target.value)} />}</Field>
          {text('services', 'Services to enable (optional)', 'systemd unit names.')}
          {text('hostname', 'Hostname (optional)')}
          {text('ssh_key', 'SSH public key (optional)', 'The public key only, from the .pub file.', true)}
          {text('sha256', 'Expected SHA-256 of the base image (optional)', 'The build stops if the download does not match.', true)}
          {!canChange ? <p className="fx-muted" role="status">{why}</p> : null}
          <div className="fx-actions"><Button variant="primary" disabled={!canChange} title={canChange ? undefined : why} onClick={() => { setTouched(true); if (!Object.keys(p).length) setStep('review'); }}>Review</Button><Button onClick={close}>Cancel</Button></div>
        </>
      ) : null}
      {step === 'review' || step === 'building' ? (
        <>
          <p>{buildSummary(d)}</p>
          <pre className="fx-code" aria-label="Request to send">{JSON.stringify(body, null, 2)}</pre>
          {error ? <p className="fx-error" role="alert">{error}</p> : null}
          {step === 'building' ? <p className="fx-muted" role="status">Building. This can take several minutes; keep this window open. There is no progress meter, the answer comes when the file is written.</p> : null}
          <div className="fx-actions">
            <Button variant="primary" busy={step === 'building'} onClick={() => void build()}>Build image</Button>
            <Button disabled={step === 'building'} onClick={() => setStep('form')}>Back</Button>
            <Button variant="ghost" aria-label="Copy the spec" title="Copy as a spec file for fluxctl build-image" onClick={() => navigator.clipboard.writeText(JSON.stringify(body, null, 2)).then(() => notify('Copied the spec'), () => notify('Copy blocked by the browser', 'bad'))}><Copy size={14} /></Button>
          </div>
        </>
      ) : null}
      {step === 'done' && result ? (
        <>
          <p><b>Built.</b> The image is at <code className="fx-mono">{result.output}</code> ({result.format}).</p>
          <p className="fx-muted">Add it to the catalog to create machines from it by name.</p>
          <Field label="Catalog name">{(id) => <input id={id} className="fx-input" value={name} onChange={(e) => setName(e.target.value)} />}</Field>
          {name && nameProblem(name) ? <p className="fx-error" role="alert">{nameProblem(name)}</p> : null}
          {error ? <p className="fx-error" role="alert">{error}</p> : null}
          <div className="fx-actions"><Button variant="primary" busy={adding} disabled={!!nameProblem(name)} onClick={() => void add()}>Add to catalog</Button><Button onClick={close}>Done</Button></div>
        </>
      ) : null}
    </Sheet>
  );
}
