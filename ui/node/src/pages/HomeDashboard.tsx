// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { Copy } from 'lucide-react';
import { Button, Card, EmptyState, Hint, LineChart, MiniSpark, Pill, Ring, Skeleton, StackBar, ago, api, fmtPct, useCountUp, usePoll, useTelemetry } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import type { ClusterHealth } from '../lib/health';
import { capacityGauge, cpuGauge, diskGauge, eventTone, fleetCounts, memoryGauge, nextAction } from '../lib/dash';
import { useRecentEvents, useVms } from '../lib/shared';
import type { AlertsReply } from '../lib/alerts';
import { alertsTile, backupsTile, diskTile, machinesTile, memoryTile, splitCount, type Tile } from '../lib/tiles';
import { useEffect, useRef, useState } from 'react';

/** A command in a terminal-style line with a copy button. */
export function CmdBlock({ cmd, notify }: { cmd: string; notify: Notify }) {
  const copy = () => navigator.clipboard.writeText(cmd).then(() => notify('Copied: ' + cmd), () => notify('Copy blocked by the browser', 'bad'));
  return (
    <div className="fx-cmd">
      <code>{cmd}</code>
      <Button size="sm" variant="ghost" onClick={() => void copy()} aria-label={`Copy command: ${cmd}`}>
        <Copy size={14} /> Copy
      </Button>
    </div>
  );
}

/** The next best action, with how serious it is, why it matters and the exact command. */
export function NextBestAction({ d, notify }: { d: ClusterHealth; notify: Notify }) {
  const n = nextAction(d);
  return (
    <Card className={`fx-nba fx-tone-${n.tone}`}>
      <div className="fx-nba-head">
        <h2>Next best action</h2>
        <Pill tone={n.tone} raw>{n.severity}</Pill>
        {n.machine ? <span className="fx-chip">on {n.machine}</span> : null}
      </div>
      <p>
        <b>{n.title}</b>
      </p>
      <p className="fx-nba-why">
        <b>Why it matters:</b> {n.why}
      </p>
      {n.command ? <CmdBlock cmd={n.command} notify={notify} /> : null}
      <p className="fx-muted" style={{ fontSize: 13, marginBottom: 0 }}>
        {n.command ? (n.safe ? 'Safe to apply automatically; ' : '') + 'Studio shows and explains. Run the command in a terminal on the machine named' : 'Nothing to run.'}
        {n.safe ? <>; <code className="fx-mono">fluxctl fix --dry-run</code> shows what it would do first.</> : n.command ? '.' : ''}
        {n.more ? <> {n.more} more item{n.more === 1 ? '' : 's'} below.</> : null}
      </p>
    </Card>
  );
}


/** The next best action as one line: how serious, what to do, the copy button. The reasons open underneath. */
export function NextActionBar({ d, notify }: { d: ClusterHealth; notify: Notify }) {
  const n = nextAction(d);
  const copy = () => (n.command ? navigator.clipboard.writeText(n.command).then(() => notify('Copied: ' + n.command), () => notify('Copy blocked by the browser', 'bad')) : undefined);
  return (
    <details className={`fx-nbabar fx-tone-${n.tone}`}>
      <summary>
        <Pill tone={n.tone} raw>{n.severity}</Pill>
        <span className="fx-nbabar-title">{n.title}</span>
        {n.machine ? <span className="fx-chip">on {n.machine}</span> : null}
        <span className="fx-nbabar-more">Why and how</span>
      </summary>
      <div className="fx-nbabar-body">
        <p className="fx-nba-why"><b>Why it matters:</b> {n.why}</p>
        {n.command ? <CmdBlock cmd={n.command} notify={notify} /> : <p className="fx-muted">Nothing to run.</p>}
        <p className="fx-muted" style={{ fontSize: 13, marginBottom: 0 }}>
          {n.command ? (n.safe ? 'Safe to apply automatically; ' : '') + 'Studio shows and explains. Run the command in a terminal on the machine named' : ''}
          {n.safe ? <>; <code className="fx-mono">fluxctl fix --dry-run</code> shows what it would do first.</> : n.command ? '.' : ''}
          {n.more ? <> {n.more} more item{n.more === 1 ? '' : 's'} below.</> : null}
        </p>
      </div>
      {n.command ? <Button size="sm" variant="ghost" className="fx-nbabar-copy" onClick={() => void copy()} aria-label={`Copy command: ${n.command}`}><Copy size={14} /> Copy</Button> : null}
    </details>
  );
}


/** A tile value that counts up from zero on load (and between samples); words such as "OK" are shown as they are. */
function TileValue({ value }: { value: string }) {
  const parts = splitCount(value);
  const shown = useCountUp(parts?.n ?? 0, 600);
  return <span className="fx-tile-value">{parts ? `${Math.round(shown)}${parts.rest}` : value}</span>;
}

/** Adds `is-changed` for a moment when the tile's colour changes (for example green to yellow), so a change is noticed without staring. */
function useToneFlash(tone: string): boolean {
  const prev = useRef(tone);
  const [on, setOn] = useState(false);
  useEffect(() => {
    if (prev.current === tone) return;
    prev.current = tone;
    setOn(true);
    const id = window.setTimeout(() => setOn(false), 1400);
    return () => window.clearTimeout(id);
  }, [tone]);
  return on;
}

function SummaryTile({ x, loading, spark }: { x: Tile; loading: boolean; spark: React.ReactNode }) {
  const flash = useToneFlash(x.tone);
  return (
    <a href={x.href} className={`fx-tile fx-tone-${x.tone}${flash ? ' is-changed' : ''}`} aria-label={`${x.label}: ${x.value}. ${x.sub}`}>
      <span className="fx-tile-label">{x.label}</span>
      {loading ? <Skeleton h={30} w={64} /> : <TileValue value={x.value} />}
      <span className="fx-tile-sub">{x.sub}</span>
      {spark}
    </a>
  );
}

/** Five numbers that answer "is everything fine?" before any scrolling: machines, memory, disk, backups, alerts. Each opens its page. */
export function HomeTiles({ d }: { d: ClusterHealth }) {
  const t = useTelemetry();
  const vms = useVms();
  const al = usePoll(() => api.get<AlertsReply>('/v1/alerts'), 15000);
  const host = t.last?.host;
  const counts = fleetCounts(vms.data?.items ?? []);
  const tiles = [
    machinesTile(counts),
    memoryTile(memoryGauge(host)),
    diskTile(diskGauge(host)),
    backupsTile(d.machines),
    alertsTile(al.data),
  ];
  const loading = (k: string) => (k === 'machines' ? vms.loading && !vms.data : k === 'memory' || k === 'disk' ? t.state === 'loading' : k === 'alerts' ? al.loading && !al.data : false);
  return (
    <section className="fx-tiles" aria-label="Summary">
      {tiles.map((x) => (
        <SummaryTile
          key={x.key}
          x={x}
          loading={loading(x.key)}
          spark={x.spark ? <MiniSpark points={x.spark === 'running' ? t.running : t.hostMem} tone={x.tone} width={120} height={26} max={x.spark === 'mem' ? 100 : undefined} /> : null}
        />
      ))}
    </section>
  );
}

/** Host health at a glance: gauges, live charts, the fleet strip and recent events. All figures come from this daemon. */
export function HomeDashboard({ d, notify }: { d: ClusterHealth; notify: Notify }) {
  const t = useTelemetry();
  const vms = useVms();
  const ev = useRecentEvents();
  const host = t.last?.host;
  const list = vms.data?.items ?? [];
  const counts = fleetCounts(list);
  const cpu = cpuGauge(t.hostCpu.length ? t.hostCpu[t.hostCpu.length - 1].v : null, host?.cpus, t.state === 'ok');
  const mem = memoryGauge(host);
  const disk = diskGauge(host);
  const running = host?.vms_running ?? counts.running;
  const cap = capacityGauge(running, d.capacity.room_for_vms, d.capacity.summary);
  const loading = t.state === 'loading';
  const gauges = [
    { key: 'cpu', label: 'CPU', g: cpu, hint: 'Share of all host CPU cores that were busy between two samples. A rate, so it needs two readings.' },
    { key: 'mem', label: 'Memory', g: mem, hint: 'Host memory in use, not counting what the system can reclaim (total minus available).' },
    { key: 'disk', label: 'Disk', g: disk, hint: 'The volume that holds machine disks (the daemon\'s state directory).' },
    { key: 'cap', label: 'Capacity', g: cap, hint: 'Running machines against the room the daemon says is left, from its memory, disk and scheduler limits.' },
  ];
  return (
    <section className="fx-dash" aria-label="Host at a glance">
      <div className="fx-dash-head">
        <h2>Host at a glance</h2>
        <span className="fx-muted">
          {t.state === 'ok' ? 'Live from this daemon, every 5 seconds' : t.state === 'unavailable' ? 'Live metrics are not available on this daemon' : 'Reading the daemon…'}
        </span>
      </div>
      {t.state === 'unavailable' ? (
        <div className="fx-note" role="note">
          <b>This daemon does not serve /v1/stats</b>, so CPU, network and per-machine charts are off. Update FluxVM to a release that has it, or run <code className="fx-mono">fluxctl top</code> in a terminal. Memory and disk below come from the health report when it has them.
        </div>
      ) : null}
      <div className="fx-gauges">
        {gauges.map(({ key, label, g, hint }) => (
          <Card key={key} className="fx-gauge-card">
            {loading ? (
              <>
                <Skeleton h={132} w={132} />
                <Skeleton h={14} w={120} />
              </>
            ) : (
              <>
                <Ring value={g.value} label={label} sub={g.sub} empty={g.empty} center={key === 'cap' && cap.room !== null ? String(cap.room) : undefined} unit={key === 'cap' ? ' free' : '%'} tone={key === 'cap' ? (cap.room === 0 ? 'bad' : cap.room !== null && cap.room < 2 ? 'warn' : 'ok') : undefined} />
                <Hint text={hint} label={`What does ${label} show?`} />
              </>
            )}
          </Card>
        ))}
      </div>
      <Card title="Fleet" action={<a href="#/machines" className="fx-chev">Machines</a>}>
        {vms.loading && !vms.data ? <Skeleton h={44} /> : (
          <StackBar
            label="Machines by state"
            emptyText="No machines yet"
            parts={[
              { key: 'run', label: 'running', value: counts.running, tone: 'ok' },
              { key: 'stop', label: 'stopped', value: counts.stopped, tone: 'idle' },
              { key: 'pause', label: 'paused', value: counts.paused, tone: 'warn' },
              { key: 'fail', label: 'failed', value: counts.failed, tone: 'bad' },
              ...(counts.other ? [{ key: 'other', label: 'starting or other', value: counts.other, tone: 'info' as const }] : []),
            ]}
          />
        )}
        {!vms.loading && counts.total === 0 ? <p className="fx-muted" style={{ marginBottom: 0 }}>No machines yet. Create one from Machines, or run <code className="fx-mono">fluxctl create NAME</code>.</p> : null}
      </Card>
      <div className="fx-dash-2">
        <Card>
          <LineChart
            title="Host memory in use"
            series={[{ name: 'Memory', points: t.hostMem, tone: 'info' }]}
            max={100}
            unit="%"
            format={(v) => v.toFixed(0)}
            note={t.fromDaemon > 0 ? `Daemon history (${Math.max(1, Math.round(t.fromDaemon / 60))} min), then live` : 'Since you opened this page'}
            empty={t.state === 'unavailable' ? 'No samples: this daemon has no /v1/stats.' : 'Collecting samples. The first points appear in a few seconds.'}
          />
        </Card>
        <Card>
          <LineChart
            title="Host CPU busy"
            series={[{ name: 'CPU', points: t.hostCpu, tone: 'warn' }]}
            max={100}
            unit="%"
            format={(v) => v.toFixed(0)}
            note="Since you opened this page (the daemon keeps no CPU history)"
            empty={t.state === 'unavailable' ? 'No samples: this daemon has no /v1/stats. fluxctl top shows CPU in a terminal.' : 'CPU is a rate, so the line starts with the second sample, a few seconds after you open this page.'}
          />
        </Card>
      </div>
      <Card title="Recent events" action={<a href="#/events" className="fx-chev">All events</a>}>
        {ev.loading && !ev.data ? (
          <Skeleton h={120} />
        ) : !ev.data?.items?.length ? (
          <EmptyState art="events" title={ev.error ? 'Events could not be read' : 'No events yet'} body={ev.error ? `${ev.error.message}. fluxctl events shows them from a terminal.` : 'Starts, stops, crashes and backups show up here as they happen. Start or stop a machine to see the first one.'} />
        ) : (
          <ul className="fx-timeline">
            {ev.data.items.slice(0, 8).map((e) => (
              <li key={`${e.ts}${e.event}${e.summary}`} className={`fx-tone-${eventTone(e.level)}`}>
                <b>{e.summary || e.event}</b>
                <time dateTime={e.ts}>{ago(e.ts)}</time>
                <small>
                  {e.source}
                  {e.target ? ` · ${e.target}` : ''} · {e.event}
                </small>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </section>
  );
}
