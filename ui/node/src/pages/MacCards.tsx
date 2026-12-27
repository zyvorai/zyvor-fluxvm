// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useState } from 'react';
import { Card, KV, Pill, api, usePoll, type Vm } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { statusPill, type EgressView } from '../lib/egress';
import { SCREEN_SIZES, canMove, cliNetwork, cliResize, hasCustomVirtio, isMacGuest, linkBadge, linkText, recoveryOn, type NetworkLink } from '../lib/macvm';
import { CopyCmd } from './Images';
import { WriteButton } from './agentUi';

/** What limits the machine's outbound traffic right now, as the daemon reports it. */
export function MacOutboundCard({ vm }: { vm: Vm }) {
  const view = usePoll(() => api.get<EgressView>(`/v1/vms/${vm.id}/network/egress`), 5000, [vm.id]);
  const pill = view.data ? statusPill(view.data, true) : null;
  return (
    <Card title="Outbound access" action={pill && <Pill tone={pill.tone}>{pill.label}</Pill>}>
      {view.error ? <p className="fx-error">{view.error.message}</p> : <p className="fx-muted">{view.data ? (view.data.enforced?.detail ?? 'Not reported.') : 'Reading…'}</p>}
    </Card>
  );
}

/** Unplug, reconnect or move a `vz` machine's network while it runs. */
export function MacNetworkCard({ vm, notify }: { vm: Vm; notify: Notify }) {
  const link = usePoll(() => api.get<NetworkLink>(`/v1/vms/${vm.id}/vz/network`), 5000, [vm.id]);
  const { busy, run } = useAct(notify);
  const [iface, setIface] = useState('en0');
  const mode = link.data?.mode;
  const badge = link.data ? linkBadge(vm, link.data) : null;
  const set = (next: string) =>
    run(next, () => api.post(`/v1/vms/${vm.id}/vz/network`, { mode: next, ...(next === 'bridge' ? { interface: iface.trim() } : {}) }), `${vm.name}: network ${next}`, () => link.refresh());
  return (
    <Card title="Network link" action={<CopyCmd cmd={cliNetwork(vm.name, mode === 'off' ? 'on' : 'off')} notify={notify} />}>
      <p>{badge && <Pill tone={badge.tone}>{badge.label}</Pill>} {linkText(link.data, vm)}</p>
      {link.error ? <p className="fx-error">{link.error.message}</p> : null}
      <div className="fx-actions">
        <WriteButton variant={mode === 'off' ? 'secondary' : 'danger'} busy={busy === 'off'} disabled={mode === 'off'} onClick={() => set('off')}>Unplug network</WriteButton>
        <WriteButton variant={mode === 'off' ? 'primary' : 'secondary'} busy={busy === 'on'} disabled={mode === 'default'} onClick={() => set('on')}>Reconnect</WriteButton>
        {canMove(vm) && <WriteButton busy={busy === 'nat'} disabled={mode === 'nat'} onClick={() => set('nat')}>Move to NAT</WriteButton>}
      </div>
      {canMove(vm) && (
        <div className="fx-actions" style={{ marginTop: 10 }}>
          <input className="fx-input" style={{ maxWidth: 140 }} aria-label="Host interface" value={iface} onChange={(e) => setIface(e.target.value)} />
          <WriteButton busy={busy === 'bridge'} disabled={!iface.trim()} onClick={() => set('bridge')}>Move to bridge</WriteButton>
        </div>
      )}
      <p className="fx-muted" style={{ marginTop: 10 }}>No reboot. The choice stays after a restart until you reconnect. After a move the guest may need to renew its address.</p>
    </Card>
  );
}

export function ScreenSizeCard({ vm, notify }: { vm: Vm; notify: Notify }) {
  const { busy, run } = useAct(notify);
  const resize = (w: number, h: number) =>
    run(`${w}x${h}`, () => api.post(`/v1/vms/${vm.id}/vz/display`, { width: w, height: h }), `Asked ${vm.name} for ${w} × ${h}`);
  return (
    <Card title="Screen size" action={<CopyCmd cmd={cliResize(vm.name, 1920, 1080)} notify={notify} />}>
      <div className="fx-actions">
        {SCREEN_SIZES.map(([w, h]) => <WriteButton key={w} size="sm" busy={busy === `${w}x${h}`} disabled={vm.status !== 'running'} onClick={() => resize(w, h)}>{w} × {h}</WriteButton>)}
      </div>
      <p className="fx-muted" style={{ marginTop: 10 }}>This changes the display’s preferred mode. The guest follows when its desktop switches to it; a guest without a desktop keeps its current mode.</p>
    </Card>
  );
}

interface SecureBoot { enabled?: boolean }
interface VirtioStatus { driver_ok?: boolean; requests?: number; errors?: number; resets?: number }

/** What Virtualization.framework gives this machine: Secure Boot, the custom Virtio device, macOS Recovery. */
export function MacFeaturesCard({ vm, notify, refresh }: { vm: Vm; notify: Notify; refresh: () => unknown }) {
  const running = vm.status === 'running';
  const secure = usePoll(async () => (running && !isMacGuest(vm) ? api.get<SecureBoot>(`/v1/vms/${vm.id}/vz/secure-boot`).catch(() => null) : null), 15000, [vm.id, running]);
  const virtio = usePoll(async () => (running && hasCustomVirtio(vm) ? api.get<VirtioStatus>(`/v1/vms/${vm.id}/vz/custom-virtio`).catch(() => null) : null), 5000, [vm.id, running]);
  const { busy, run } = useAct(notify);
  const stopped = vm.status === 'stopped' || vm.status === 'failed';
  const rows: [string, React.ReactNode][] = [];
  if (!isMacGuest(vm)) rows.push(['Secure Boot', !running ? 'Shown while running' : secure.data ? (secure.data.enabled ? 'On' : 'Off') : '—']);
  if (hasCustomVirtio(vm)) rows.push(['virtio-flux device', virtio.data ? `${virtio.data.driver_ok ? 'driver ready' : 'waiting for the guest driver'}, ${virtio.data.requests ?? 0} requests, ${virtio.data.errors ?? 0} errors` : 'Shown while running']);
  if (isMacGuest(vm)) rows.push(['Next start', recoveryOn(vm) ? 'macOS Recovery' : 'Normal']);
  return (
    <Card title="Mac features" className="fx-span">
      <KV rows={rows} />
      <div className="fx-actions" style={{ marginTop: 10 }}>
        {isMacGuest(vm) && (
          <WriteButton busy={busy === 'recovery'} disabled={!stopped} title={stopped ? '' : 'Stop the machine first'} onClick={() => run('recovery', () => api.post(`/v1/vms/${vm.id}/vz/recovery`, { enabled: !recoveryOn(vm) }), recoveryOn(vm) ? 'Starts normally again' : 'Next start goes to macOS Recovery', async () => { await refresh(); })}>
            {recoveryOn(vm) ? 'Start normally' : 'Start in Recovery'}
          </WriteButton>
        )}
        {hasCustomVirtio(vm) && <WriteButton busy={busy === 'reset'} disabled={!running} onClick={() => run('reset', () => api.post(`/v1/vms/${vm.id}/vz/custom-virtio/reset`, {}), 'virtio-flux reset requested')}>Reset virtio-flux</WriteButton>}
      </div>
    </Card>
  );
}
