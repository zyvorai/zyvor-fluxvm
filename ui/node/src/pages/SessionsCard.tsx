// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Button, Card, Pill, Skeleton, ago, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { listSessions, otherSessions, revokeOthers, revokeSession, secToMs } from '../lib/sessions';

/** The signed-in user's own sessions, with "Sign out other devices". Hidden unless this is a cookie session. */
export function SessionsCard({ notify }: { notify: Notify }) {
  const s = usePoll(listSessions, 30000);
  const [busy, setBusy] = useState('');
  if (s.data === null) return s.loading ? <Card title="Your sessions"><Skeleton h={80} /></Card> : null;
  const rows = s.data;
  const others = otherSessions(rows);
  const run = async (key: string, fn: () => Promise<number>, done: (n: number) => string) => {
    setBusy(key);
    try {
      notify(done(await fn()));
    } catch (e) {
      notify((e as Error).message, 'bad');
    } finally {
      setBusy('');
      void s.refresh();
    }
  };
  return (
    <Card title="Your sessions">
      <div className="fx-table-wrap">
        <table className="fx-table" aria-label="Your sessions">
          <thead><tr><th>Signed in</th><th>Last active</th><th /></tr></thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id}>
                <td>{ago(secToMs(r.created))} {r.current ? <Pill tone="ok" dot={false}>This device</Pill> : null}</td>
                <td>{ago(secToMs(r.last_seen))}</td>
                <td>
                  {r.current ? null : (
                    <Button size="sm" variant="ghost" busy={busy === r.id} disabled={!!busy} aria-label={`Sign out session ${r.id.slice(0, 6)}`} onClick={() => void run(r.id, () => revokeSession(r.id), () => 'Signed out that device')}>Sign out</Button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="fx-muted">Only your own sign-ins are listed. The session you are using is never ended from here.</p>
      <Button variant="danger" disabled={!others.length || !!busy} busy={busy === 'all'} onClick={() => void run('all', revokeOthers, (n) => `Signed out ${n} other ${n === 1 ? 'device' : 'devices'}`)}>Sign out other devices</Button>
    </Card>
  );
}
