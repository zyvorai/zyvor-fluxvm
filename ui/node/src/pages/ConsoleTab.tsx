// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Card, Segmented, api } from '@fluxvm/ui-core';
import { TerminalView } from './TerminalView';

type Kind = 'console' | 'serial';

/** Guest shell (through the guest agent) or the serial port, in the browser. */
export function ConsoleTab({ id, running, agent }: { id: string; running: boolean; agent: boolean }) {
  const [kind, setKind] = useState<Kind>('console');
  const connect = async (cols: number, rows: number) => {
    const t = await api.post<{ ticket: string }>(`/v1/vms/${id}/ws-ticket`, { kind });
    return `/console/ws/${t.ticket}?cols=${cols}&rows=${rows}`;
  };
  return (
    <Card title="Console" action={<Segmented label="Console type" value={kind} onChange={setKind} options={[{ value: 'console', label: 'Shell' }, { value: 'serial', label: 'Serial' }]} />}>
      {!running ? <p className="fx-muted">Start the machine to open a console.</p> : null}
      {/* key: switching type, or the machine starting or stopping, remounts: a fresh terminal and ticket, and no output left from the last run */}
      <TerminalView key={`${kind}-${running}`} connect={connect} failHint={kind === 'console' ? (agent ? 'The guest agent did not answer: it may still be starting, or the image may not contain it. The Serial tab works without it.' : 'This machine was created without the guest agent, which the Shell needs. Use Serial here, or SSH from the Connect tab.') : undefined} resize={kind === 'console' ? 'flat' : 'none'} hint={kind === 'console' ? 'Interactive shell through the guest agent.' : 'Raw serial port. Works before the guest agent is up; on non-QEMU backends it is a read-only log.'} />
    </Card>
  );
}
