// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Trash2 } from 'lucide-react';
import { Button, Card, Field, api } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { keysProblem, parseKeys, userProblem } from '../lib/sshkeys';
import { WriteButton } from './agentUi';

/** List, add and remove a guest user's authorized SSH keys through the QEMU guest agent. */
export function SshKeysCard({ id, notify }: { id: string; notify: Notify }) {
  const [user, setUser] = useState('root');
  const [keys, setKeys] = useState<{ user: string; list: string[] } | null>(null);
  const [text, setText] = useState('');
  const [err, setErr] = useState('');
  const { busy, run } = useAct(notify);
  const base = `/v1/vms/${id}/guest/ssh-keys`;

  const load = async (u = user) => {
    setErr('');
    if (userProblem(u)) return setErr(userProblem(u));
    try {
      const r = await api.get<{ keys: string[] }>(`${base}?username=${encodeURIComponent(u)}`);
      setKeys({ user: u, list: r.keys ?? [] });
    } catch (e) {
      setKeys(null);
      setErr((e as Error).message);
    }
  };
  const add = async () => {
    const problem = userProblem(user) || keysProblem(text);
    if (problem) return setErr(problem);
    setErr('');
    if (await run('add', () => api.post(`/v1/vms/${id}/guest/ssh-keys`, { username: user, keys: parseKeys(text) }), `Key added for ${user}`)) {
      setText('');
      await load();
    }
  };

  return (
    <Card title="SSH keys" action={<Button size="sm" onClick={() => load()}>Show keys</Button>}>
      <Field label="Guest user">{(i) => <input id={i} className="fx-input fx-mono" value={user} onChange={(e) => { setUser(e.target.value); setKeys(null); }} />}</Field>
      {keys ? (
        keys.list.length === 0 ? <p className="fx-muted">{keys.user} has no authorized keys.</p> : (
          <ul className="fx-feed">
            {keys.list.map((k) => (
              <li key={k}>
                <span className="fx-mono" title={k}>{k.length > 60 ? `${k.slice(0, 24)}…${k.slice(-28)}` : k}</span>
                <WriteButton size="sm" variant="ghost" aria-label="Remove key" title="Remove this key" busy={busy === k} onClick={async () => { if (await run(k, () => api.post(`/v1/vms/${id}/guest/ssh-keys/remove`, { username: keys.user, keys: [k] }), 'Key removed')) await load(keys.user); }}><Trash2 size={14} /></WriteButton>
              </li>
            ))}
          </ul>
        )
      ) : null}
      <Field label="Add public keys" hint="One per line, from your .pub file.">{(i) => <textarea id={i} className="fx-input fx-mono" rows={3} value={text} onChange={(e) => setText(e.target.value)} placeholder="ssh-ed25519 AAAA… you@mac" />}</Field>
      {err ? <p className="fx-error" role="alert">{err}</p> : null}
      <div className="fx-actions"><WriteButton variant="primary" busy={busy === 'add'} disabled={!text.trim()} onClick={add}>Add keys</WriteButton></div>
    </Card>
  );
}
