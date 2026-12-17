// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The workbench of an agent session: run commands and see their results, git, uploads, preview URLs and a browser, and the
// environment checks. Each part is a page of its own in everything but name; the session must be running to use them.
import { useState } from 'react';
import { Card, Segmented } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { RunSection } from './AgentRun';
import { GitSection } from './AgentGit';
import { UploadsSection } from './AgentUploads';
import { EnvironmentSection, PreviewSection } from './AgentExpose';

type WSec = 'run' | 'git' | 'uploads' | 'preview' | 'env';

export function WorkbenchTab({ id, live, notify, initial = 'run' }: { id: string; live: boolean; notify: Notify; initial?: string }) {
  const [sec, setSec] = useState<WSec>((['run', 'git', 'uploads', 'preview', 'env'] as string[]).includes(initial) ? (initial as WSec) : 'run');
  if (!live) return <Card title="Workbench"><p className="fx-muted">The session is not running. Its workbench needs a running machine; checkpoints and history are still available.</p></Card>;
  return (
    <div className="fx-grid">
      <Segmented label="Workbench" value={sec} onChange={setSec} options={[{ value: 'run', label: 'Run' }, { value: 'git', label: 'Git' }, { value: 'uploads', label: 'Uploads' }, { value: 'preview', label: 'Previews' }, { value: 'env', label: 'Environment' }]} />
      {sec === 'run' ? <RunSection id={id} notify={notify} /> : sec === 'git' ? <GitSection id={id} notify={notify} /> : sec === 'uploads' ? <UploadsSection id={id} notify={notify} /> : sec === 'preview' ? <PreviewSection id={id} notify={notify} /> : <EnvironmentSection id={id} notify={notify} />}
    </div>
  );
}
