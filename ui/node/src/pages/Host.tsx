// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0


import { Cpu } from 'lucide-react';
import { Button, Card, EmptyState, Hero, KV, Skeleton, Tabs, api, navigate, useRoute, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { useAct } from '../lib/act';
import { GenericTable, flatten, rowsOf } from '../lib/generic';
import { canChange, denied, useGate } from '../lib/gate';
import { AppleTab, GpusTab, StorageTab } from './HostHw';
import { HostDetailsPanel } from './HostDetails';

type Tab = 'overview' | 'gpus' | 'storage' | 'apple' | 'pool';
type Row = Record<string, unknown>;

function Facts({ path, empty }: { path: string; empty: string }) {
  const d = usePoll(() => api.get<unknown>(path).catch(() => null), 10000);
  const rows = flatten(d.data);
  if (d.loading && !d.data) return <Skeleton h={100} />;
  return rows.length ? <KV rows={rows} /> : <p className="fx-muted">{empty}</p>;
}

interface PoolVm { id: string; name?: string; status?: unknown }

/** The Mac VM pool: pre-created macOS machines a launch can check out, then hand back. */
function MacPoolTab({ notify }: { notify: Notify }) {
  const role = useGate();
  const off = !canChange(role);
  const status = usePoll(() => api.get<unknown>('/v1/macos-pool/status').catch(() => null), 8000);
  const list = usePoll(async () => (await api.get<PoolVm[]>('/v1/macos-pool').catch(() => [])) ?? [], 8000);
  const { busy, run } = useAct(notify);
  const rows = Array.isArray(list.data) ? list.data : [];
  const after = async () => { await list.refresh(); await status.refresh(); };
  return (
    <>
      <div className="fx-grid cols-2">
        <Card title="Pool" action={<Button size="sm" variant="primary" disabled={off} title={denied(role)} busy={busy === 'checkout'} onClick={() => run('checkout', () => api.post('/v1/macos-pool/checkout'), 'Checked out a pool machine', after)}>Check out</Button>}>
          {status.loading && !status.data ? <Skeleton h={80} /> : flatten(status.data).length ? <KV rows={flatten(status.data)} /> : <p className="fx-muted">The pool reports nothing.</p>}
        </Card>
        <Card title="Machines">
          {list.loading && !rows.length ? <Skeleton h={80} /> : rows.length === 0 ? <EmptyState title="The pool is empty" body="Enroll a macOS machine into the pool, or check one out when it has some." /> : (
            <div className="fx-table-wrap"><table className="fx-table"><tbody>
              {rows.map((v) => (
                <tr key={v.id}>
                  <td className="vm-name">{v.name ?? v.id.slice(0, 8)}</td>
                  <td><span className="fx-row-actions">
                    <Button size="sm" variant="ghost" disabled={off} title={denied(role)} busy={busy === 'enroll' + v.id} onClick={() => run('enroll' + v.id, () => api.post(`/v1/macos-pool/${v.id}/enroll`), 'Enrolled', after)}>Enroll</Button>
                    <Button size="sm" variant="ghost" disabled={off} title={denied(role)} busy={busy === 'return' + v.id} onClick={() => run('return' + v.id, () => api.post(`/v1/macos-pool/${v.id}/return`), 'Returned to the pool', after)}>Return</Button>
                  </span></td>
                </tr>
              ))}
            </tbody></table></div>
          )}
        </Card>
      </div>
    </>
  );
}

export function HostPage({ notify, os }: { notify: Notify; os: 'linux' | 'macos' | 'unknown' }) {
  const route = useRoute();
  const tabs: { value: Tab; label: string }[] = [{ value: 'overview', label: 'Overview' }, ...(os !== 'macos' ? [{ value: 'gpus' as Tab, label: 'GPUs and devices' }] : []), { value: 'storage', label: 'Storage' }, ...(os !== 'linux' ? [{ value: 'apple' as Tab, label: 'Apple host' }, { value: 'pool' as Tab, label: 'Mac pool' }] : [])];
  const asked = route.query.get('tab');
  const t: Tab = tabs.find((x) => x.value === asked)?.value ?? 'overview';
  const setTab = (v: Tab) => navigate(v === 'overview' ? '/host' : `/host?tab=${v}`);
  return (
    <>
      <Hero eyebrow="Node" title="The machine under" accent="your machines." lede="Memory, pressure and topology, where the disk goes, GPU passthrough on Linux and Virtualization.framework details on a Mac. Changes to the hardware ask you to type the device name first." />
      <HostDetailsPanel notify={notify} />
      <Tabs<Tab> value={t} onChange={setTab} tabs={tabs} />
      <div className="fx-section">
        {t === 'overview' ? (
          <div className="fx-grid cols-2">
            <Card title="Memory"><Facts path="/v1/host/memory" empty="Memory is not reported on this host." /></Card>
            <Card title="Pressure"><Facts path="/v1/host/pressure" empty="Pressure stall information is not available (Linux only)." /></Card>
            <Card title="Topology"><Facts path="/v1/host/topology" empty="No topology reported." /></Card>
            <Card title="Confidential computing"><Facts path="/v1/host/confidential" empty="Not reported." /></Card>
            {os !== 'macos' ? <Card title="Hibernation"><Facts path="/v1/host/hibernation" empty="Hibernation facts are not reported on this host." /></Card> : null}
          </div>
        ) : t === 'gpus' ? <GpusTab notify={notify} /> : t === 'storage' ? <StorageTab /> : t === 'pool' ? <MacPoolTab notify={notify} /> : (
          <>
            <AppleTab notify={notify} />
            <div className="fx-section fx-grid cols-2">
              <Card title={<><Cpu size={16} /> Virtual networks</>}><VzNets /></Card>
              <Card title="Local model server"><Facts path="/v1/host/infer" empty="No host model server answering." /></Card>
            </div>
          </>
        )}
      </div>
    </>
  );
}

function VzNets() {
  const n = usePoll(async () => rowsOf(await api.get<unknown>('/v1/vznets').catch(() => ({ items: [] })), 'items'), 15000);
  return <GenericTable rows={n.data ?? []} empty="No vmnet networks." />;
}
