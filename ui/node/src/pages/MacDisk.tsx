// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { Button, Card, EmptyState, KV, Meter, Skeleton, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { fmtBytes, volumeTone } from '../lib/hostHw';
import { MAC_DISK_NOTE, diskUsedPercent, unusedVolumes, type MacDisk as Disk } from '../lib/macDisk';
import { CopyCmd } from './Images';

export function MacDiskView({ d, notify }: { d: Disk; notify: Notify }) {
  const pct = diskUsedPercent(d.disk);
  const unused = unusedVolumes(d.volumes);
  return (
    <>
      <Card title="Disk" action={<CopyCmd notify={notify} cmd={d.fluxctl.df} />}>
        {pct == null ? <p className="fx-muted">The daemon could not read the size of this disk.</p> : (
          <>
            <Meter value={pct} tone={volumeTone(pct)} label="Disk used" />
            <p>{fmtBytes((d.disk.total_bytes ?? 0) - (d.disk.free_bytes ?? 0))} used of {fmtBytes(d.disk.total_bytes)} <span className="fx-muted">· {fmtBytes(d.disk.free_bytes)} free</span></p>
          </>
        )}
        <KV rows={[['Images', fmtBytes(d.images_bytes)], ['Instances', `${fmtBytes(d.instances.bytes)} in ${d.instances.count}`], ['Volumes', `${fmtBytes(d.volumes.reduce((n, v) => n + v.bytes, 0))} in ${d.volumes.length}`]]} />
      </Card>
      <div className="fx-section">
        <Card title="What a prune would free" action={<CopyCmd notify={notify} cmd={d.fluxctl.prune_preview} />}>
          <p>Stopped instances: <b>{fmtBytes(d.prune_preview.would_free_bytes)}</b> · with unused volumes: <b>{fmtBytes(d.prune_preview.with_volumes_would_free_bytes)}</b></p>
          <p className="fx-muted">{d.prune_preview.note}. {MAC_DISK_NOTE}</p>
          {d.instances.stopped.length ? <ul>{d.instances.stopped.map((s) => <li key={s.name}><b>{s.name}</b> <span className="fx-muted">{fmtBytes(s.bytes)}</span></li>)}</ul> : <p className="fx-muted">No stopped instance.</p>}
          <p><CopyCmd notify={notify} cmd={d.fluxctl.prune} /></p>
        </Card>
      </div>
      <div className="fx-section">
        <Card title="Volumes">
          {d.volumes.length === 0 ? <EmptyState title="No named volumes" body="Named volumes keep data across instances; none exists on this Mac." /> : (
            <div className="fx-table-wrap"><table className="fx-table"><thead><tr><th>Volume</th><th>Size</th><th>Used by</th></tr></thead><tbody>
              {d.volumes.map((v) => <tr key={v.name}><td className="vm-name">{v.name}</td><td className="fx-mono">{fmtBytes(v.bytes)}</td><td className="fx-muted">{v.used_by.length ? v.used_by.join(', ') : 'nothing (would be pruned with --volumes)'}</td></tr>)}
            </tbody></table></div>
          )}
          {unused.length ? <p className="fx-muted">{unused.length} unused.</p> : null}
        </Card>
      </div>
    </>
  );
}

export function MacDisk({ notify }: { notify: Notify }) {
  const p = usePoll(() => api.get<Disk>('/v1/mac/disk'), 30000);
  if (p.error && !p.data) return <Card title="Disk"><p className="fx-error" role="alert">Could not read disk use: {p.error.message}</p><Button size="sm" onClick={() => void p.refresh()}>Retry</Button></Card>;
  if (!p.data) return <Skeleton h={160} />;
  return <MacDiskView d={p.data} notify={notify} />;
}
