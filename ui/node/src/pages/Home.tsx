// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { useEffect, useState } from 'react';
import { Copy, Download, ListChecks, Rocket } from 'lucide-react';
import { Button, Card, EmptyState, Hero, Pill, Reveal, Skeleton, ago, api, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { CopyCmd } from './Images';
import { HomeHostCards } from './HostDetails';
import { SetupHomeCard } from './Setup';
import { MacHomeCard } from './Mac';
import { HomeDashboard, HomeTiles, NextActionBar } from './HomeDashboard';
import { BackupsCard } from './Backups';
import { KubeOpsCard } from './KubeOps';
import { useAct } from '../lib/act';
import { BUNDLE_COMMAND, BUNDLE_NOTE, bundleSummary, downloadSupportBundle, previewLines, previewSummary, previewSupportBundle, type BundlePreview } from '../lib/bundle';
import { stepTone, stepWord, upAdvice, upCommand, type UpPlan } from '../lib/up';
import { checkTone, checkWord, needsAttention, notChecked, type SetupReport } from '../lib/doctor';
import { UPGRADE_COMMAND, upgradeDetails, upgradeTone, upgradeWord, type UpgradeStatus } from '../lib/upgrade';
import { AGENTS_COMMAND, AGENTS_REPAIR_COMMAND, agentTone, agentWord, logsCommand, repairSummary, repairable, restartCommand, runningText, type AgentLog, type AgentsReport, type RepairResult } from '../lib/agents';
import { SELF_TEST_COMMAND, SELF_TEST_FIX_COMMAND, explainCommand, selfTestTone, selfTestWord, todo, type SelfTestReport } from '../lib/selfTest';
import { copyFor, lightWord, needs, tone, type ClusterHealth, type HealthItem, type MachineHealth } from '../lib/health';
import { WriteButton } from './agentUi';

function ItemRow({ i, notify }: { i: HealthItem; notify: Notify }) {
  const cmd = copyFor(i);
  const f = i.fix;
  return (
    <li>
      <Pill tone={tone(i.severity)}>{lightWord(i.severity)}</Pill>
      <span>
        {i.message}
        {i.cause ? <div className="fx-muted">Why: {i.cause}</div> : null}
        {f ? (
          <div className="fx-muted">
            {f.command ? <>Fix: <code className="fx-mono">{f.command}</code></> : f.steps ? <>Fix: {f.steps}</> : null}
            {needs(f).length ? <> · {needs(f).join(' · ')}</> : null}
          </div>
        ) : null}
        {i.explain ? <div className="fx-muted">More: <code className="fx-mono">fluxctl explain {i.explain}</code></div> : null}
      </span>
      {cmd ? <CopyCmd notify={notify} cmd={cmd} /> : null}
    </li>
  );
}

/** "Get started": the checklist `fluxctl up` works through, read-only, with the exact command to copy. */
function GetStarted({ notify }: { notify: Notify }) {
  const p = usePoll(() => api.get<UpPlan>('/v1/up/plan'), 15000);
  if (!p.data) {
    // An older daemon has no plan route; the command still works, so say so instead of hiding the feature.
    return <Card title="Get started"><p className="fx-muted">{p.loading ? 'Checking this machine.' : 'This daemon cannot show the plan. Run the command below on the machine; it checks everything itself.'}</p><CopyCmd notify={notify} cmd="fluxctl up --dry-run" /></Card>;
  }
  const d = p.data;
  return (
    <Card title="Get started" action={<Pill tone={d.nothing_to_do ? 'ok' : d.can_run ? 'warn' : 'bad'}>{d.nothing_to_do ? 'Set up' : d.can_run ? 'Ready to start' : 'Blocked'}</Pill>}>
      <p>{d.headline}</p>
      <p className="fx-muted">{upAdvice(d)}</p>
      <ul className="fx-feed">
        {d.steps.map((s) => (
          <li key={s.id}>
            <Pill tone={stepTone(s.state)}>{stepWord(s.state)}</Pill>
            <span>
              {s.title}: {s.detail}
              {s.state !== 'done' && s.fix ? <div className="fx-muted">Fix: {s.fix}</div> : null}
              {s.state !== 'done' && s.code ? <div className="fx-muted">More: <code className="fx-mono">fluxctl explain {s.code}</code></div> : null}
            </span>
          </li>
        ))}
      </ul>
      <p><CopyCmd notify={notify} cmd={upCommand(d)} /> <CopyCmd notify={notify} cmd={upCommand(d, true)} /></p>
      <p className="fx-muted">Then try:</p>
      <ul className="fx-feed">{d.next_commands.map((c) => <li key={c.command}><span>{c.why}</span><CopyCmd notify={notify} cmd={c.command} /></li>)}</ul>
      <p className="fx-muted">Studio only shows the plan. Run the copied command in a terminal on this machine.</p>
    </Card>
  );
}

function Machine({ m, notify }: { m: MachineHealth; notify: Notify }) {
  return (
    <Card title={<>{m.name}{m.local ? <span className="fx-muted"> (this machine)</span> : null}</>} action={<Pill tone={tone(m.light)}>{lightWord(m.light)}</Pill>}>
      <p>{m.headline}</p>
      <p className="fx-muted">{m.capacity.summary}</p>
      <p className="fx-muted">
        Last backup: {m.last_backup}
        {m.version ? <> · FluxVM {m.version}</> : null}
        {m.update ? <> · update to {m.update.wanted} available</> : null}
      </p>
      {m.items.length === 0 ? <p className="fx-muted">{m.checks_passed} checks passed. Nothing to do.</p> : <ul className="fx-feed">{m.items.map((i) => <ItemRow key={i.id} i={i} notify={notify} />)}</ul>}
    </Card>
  );
}

/** "Check my setup": the whole-setup list of `fluxctl doctor`, one green/yellow/red line each, run when the button is pressed. */
function CheckMySetup({ notify }: { notify: Notify }) {
  const { busy, run } = useAct(notify);
  const [r, setR] = useState<SetupReport | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const check = () => void run('doctor', async () => {
    try {
      setR(await api.get<SetupReport>('/v1/doctor'));
      setErr(null);
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    }
  });
  const bundle = () => void run('bundle2', async () => {
    const d = await downloadSupportBundle();
    notify(bundleSummary(d.name, d.bytes, d.skipped));
  });
  return (
    <Card title="Check my setup" action={<Button size="sm" onClick={check} busy={busy === 'doctor'}><ListChecks size={14} /> {r ? 'Check again' : 'Check my setup'}</Button>}>
      {!r && !err ? <p className="fx-muted">One check of this machine, the service, Kubernetes and the rest, in plain English. It changes nothing. For the full check (Docker, registry logins, a Mac fleet), run <code className="fx-mono">fluxctl doctor</code> in a terminal; <code className="fx-mono">fluxctl doctor --fix</code> applies the safe fixes.</p> : null}
      {err ? <p className="fx-muted">Could not run the check: {err}. An older FluxVM daemon does not have it; run <code className="fx-mono">fluxctl doctor</code> on the machine instead.</p> : null}
      {r ? (
        <>
          <p><Pill tone={checkTone({ light: r.light, checked: true })}>{checkWord({ light: r.light, checked: true })}</Pill> {r.headline}</p>
          <ul className="fx-feed">
            {r.checks.filter((c) => c.checked).map((c) => (
              <li key={c.area}>
                <Pill tone={checkTone(c)}>{checkWord(c)}</Pill>
                <span>
                  {c.title}: {c.message}
                  {c.next && c.light !== 'ok' ? <div className="fx-muted">Next: {c.next}</div> : null}
                </span>
                {c.command && c.light !== 'ok' ? <CopyCmd notify={notify} cmd={c.command} /> : null}
              </li>
            ))}
          </ul>
          {notChecked(r).map((n) => <p key={n.command} className="fx-muted">Not checked here: {n.titles.join(', ')}. Run <code className="fx-mono">{n.command}</code> in a terminal.</p>)}
          {r.offer_support_bundle ? <p><WriteButton size="sm" variant="ghost" onClick={bundle} busy={busy === 'bundle2'}><Download size={14} /> Download support bundle</WriteButton> <span className="fx-muted">Something is red; send this file to whoever helps you. {needsAttention(r).length} line(s) need attention.</span></p> : null}
        </>
      ) : null}
    </Card>
  );
}

/** "Background services": this Mac's FluxVM LaunchAgents (`fluxctl agents`). Repair loads the ones that are installed but not loaded. */
function AgentsCard({ notify }: { notify: Notify }) {
  const { busy, run } = useAct(notify);
  const p = usePoll(() => api.get<AgentsReport>('/v1/agents'), 15000);
  const r = p.data;
  const [shown, setShown] = useState<AgentLog | null>(null);
  // Nothing to show on a Mac without FluxVM services (or on Linux): no card instead of an empty one.
  if (!r || r.agents.length === 0) return null;
  const fix = () => void run('agents-repair', async () => {
    const out = await api.post<RepairResult[]>('/v1/agents/repair', {});
    notify(repairSummary(out), out.some((x) => !x.ok) ? 'bad' : undefined);
    p.refresh();
  });
  const restart = (label: string) => void run('agent-' + label, async () => {
    await api.post(`/v1/agents/${encodeURIComponent(label)}/restart`, {});
    notify('Restarted ' + label);
    p.refresh();
  });
  const showLog = (label: string) => void run('log-' + label, async () => {
    setShown(await api.get<AgentLog>(`/v1/agents/${encodeURIComponent(label)}/log?lines=40`));
  });
  return (
    <Card title="Background services" action={<><CopyCmd notify={notify} cmd={AGENTS_COMMAND} /> {repairable(r).length ? <WriteButton size="sm" onClick={fix} busy={busy === 'agents-repair'}>Load {repairable(r).length}</WriteButton> : null}</>}>
      <p>{r.headline}</p>
      <ul className="fx-feed">
        {r.agents.map((a) => (
          <li key={a.label}>
            <Pill tone={agentTone(a.health)}>{agentWord(a.health)}</Pill>
            <span>
              {a.name}: {runningText(a)}
              {a.what_to_do ? <div className="fx-muted">What to do: {a.what_to_do}</div> : null}
              <div className="fx-muted"><code className="fx-mono">{restartCommand(a)}</code> <WriteButton size="sm" onClick={() => restart(a.label)} busy={busy === 'agent-' + a.label}>Restart</WriteButton> <Button size="sm" onClick={() => showLog(a.label)} busy={busy === 'log-' + a.label}>Log</Button> <code className="fx-mono">{logsCommand(a)}</code></div>
              {shown?.label === a.label ? <pre className="fx-mono">{shown.text}</pre> : null}
            </span>
          </li>
        ))}
      </ul>
      {repairable(r).length ? <p className="fx-muted">Or run <code className="fx-mono">{AGENTS_REPAIR_COMMAND}</code> in a terminal. It never edits a service file and never uses sudo.</p> : null}
    </Card>
  );
}

/** "Self-test": the smoke check of `fluxctl self-test`, run when the button is pressed. It changes nothing. */
function SelfTestCard({ notify }: { notify: Notify }) {
  const { busy, run } = useAct(notify);
  const [r, setR] = useState<SelfTestReport | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [last, setLast] = useState<number | null>(null);
  // The daemon keeps the last report it produced (`null` before the first run), so the card is not empty after a reload.
  useEffect(() => {
    let live = true;
    api.get<SelfTestReport | null>('/v1/self-test').then((d) => { if (live && d && Array.isArray(d.checks)) { setR(d); setLast(d.ts); } }, () => undefined);
    return () => { live = false; };
  }, []);
  const go = () => void run('self-test', async () => {
    try {
      setR(await api.post<SelfTestReport>('/v1/self-test', {}));
      setLast(null);
      setErr(null);
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    }
  });
  return (
    <Card title="Self-test" action={<><CopyCmd notify={notify} cmd={SELF_TEST_COMMAND} /> <Button size="sm" onClick={go} busy={busy === 'self-test'}><ListChecks size={14} /> {r ? 'Run again' : 'Run'}</Button></>}>
      {!r && !err ? <p className="fx-muted">A quick end-to-end check of this install: the daemon, the Docker socket, the VM backend, the cache folder, disk space, the scheduler and the service. It changes nothing. <code className="fx-mono">{SELF_TEST_FIX_COMMAND}</code> in a terminal applies the safe fixes.</p> : null}
      {err ? <p className="fx-muted">Could not run the self-test: {err}. An older FluxVM daemon does not have it; run <code className="fx-mono">{SELF_TEST_COMMAND}</code> on the machine instead.</p> : null}
      {r ? (
        <>
          <p><Pill tone={selfTestTone(r.status)}>{selfTestWord(r.status)}</Pill> {r.headline}{last ? <span className="fx-muted"> Last run {ago(new Date(last * 1000).toISOString())}. Run again for a fresh result.</span> : null}</p>
          <ul className="fx-feed">
            {r.checks.map((c) => (
              <li key={c.id}>
                <Pill tone={selfTestTone(c.status)}>{selfTestWord(c.status)}</Pill>
                <span>
                  {c.name}: {c.detail}
                  {c.what_to_do && (c.status === 'fail' || c.status === 'warn') ? <div className="fx-muted">What to do: {c.what_to_do}</div> : null}
                  {explainCommand(c) ? <div className="fx-muted">More: <code className="fx-mono">{explainCommand(c)}</code></div> : null}
                </span>
              </li>
            ))}
          </ul>
          {todo(r).length ? <p className="fx-muted">Run <code className="fx-mono">{SELF_TEST_FIX_COMMAND}</code> in a terminal to apply the safe repairs, then run this again.</p> : null}
        </>
      ) : null}
    </Card>
  );
}

/** "Updates": the status of `fluxctl upgrade --check`, read when the button is pressed (it asks the release list, installs nothing). */
function UpdatesCard({ notify }: { notify: Notify }) {
  const { busy, run } = useAct(notify);
  const [s, setS] = useState<UpgradeStatus | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const check = () => void run('upgrade', async () => {
    try {
      setS(await api.get<UpgradeStatus>('/v1/upgrade/check'));
      setErr(null);
    } catch (e) {
      setErr(e instanceof Error ? e.message : String(e));
    }
  });
  return (
    <Card title="Updates" action={<><CopyCmd notify={notify} cmd={UPGRADE_COMMAND} /> <Button size="sm" onClick={check} busy={busy === 'upgrade'}><ListChecks size={14} /> {s ? 'Check again' : 'Check for updates'}</Button></>}>
      {!s && !err ? <p className="fx-muted">Is there a newer release you can install? This only looks; <code className="fx-mono">fluxctl upgrade</code> in a terminal does the upgrade, after asking.</p> : null}
      {err ? <p className="fx-muted">Could not check: {err}. Run <code className="fx-mono">{UPGRADE_COMMAND}</code> in a terminal instead.</p> : null}
      {s ? (
        <>
          <p><Pill tone={upgradeTone(s)}>{upgradeWord(s)}</Pill> {s.line}</p>
          {upgradeDetails(s).map((l) => <p key={l} className="fx-muted">{l}</p>)}
        </>
      ) : null}
    </Card>
  );
}

/** Download the support bundle: versions, health, recent logs, instances, config and host facts with secrets removed. */
function SupportBundle({ notify }: { notify: Notify }) {
  const { busy, run } = useAct(notify);
  const copy = () => navigator.clipboard.writeText(BUNDLE_COMMAND).then(() => notify('Copied: ' + BUNDLE_COMMAND), () => notify('Copy blocked by the browser', 'bad'));
  const download = () => void run('bundle', async () => {
    const d = await downloadSupportBundle();
    notify(bundleSummary(d.name, d.bytes, d.skipped));
  });
  const [preview, setPreview] = useState<BundlePreview | null>(null);
  const show = () => void run('bundle-preview', async () => {
    setPreview(await previewSupportBundle());
  });
  return (
    <Card title="Support bundle" action={<WriteButton size="sm" onClick={download} busy={busy === 'bundle'}><Download size={14} /> Download support bundle</WriteButton>}>
      <p>One file with the versions, this health report, recent logs, your instances, the settings in effect and disk, memory and network facts. Tokens, passwords, keys and kubeconfig credentials are removed.</p>
      <p className="fx-muted">{BUNDLE_NOTE} If the daemon is stopped, run <code className="fx-mono">{BUNDLE_COMMAND}</code> in a terminal; it works without the daemon.</p>
      <WriteButton size="sm" variant="ghost" onClick={show} busy={busy === 'bundle-preview'}><ListChecks size={14} /> Show what is included</WriteButton>{' '}
      <Button size="sm" variant="ghost" onClick={() => void copy()}><Copy size={14} /> Copy as fluxctl</Button>
      {preview ? (
        <div>
          <ul className="fx-feed">{previewLines(preview).map((l) => <li key={l}><span className="fx-mono">{l}</span></li>)}</ul>
          <p className="fx-muted">{previewSummary(preview)}</p>
        </div>
      ) : null}
    </Card>
  );
}

/** The first page: is the cluster fine, in words anyone can read, with the next thing to do and a copy button for each fix. */
export function HomePage({ notify }: { notify: Notify }) {
  const [start, setStart] = useState(false);
  const h = usePoll(() => api.get<ClusterHealth>('/v1/cluster/health'), 10000);
  const copy = (cmd: string) => navigator.clipboard.writeText(cmd).then(() => notify('Copied: ' + cmd), () => notify('Copy blocked by the browser', 'bad'));
  if (h.loading && !h.data) return <><Hero eyebrow="Home" title="Checking your cluster" lede="One moment." /><Skeleton h={140} /></>;
  if (!h.data) {
    return (
      <>
        <Hero eyebrow="Home" title="Cluster health is not available" lede="This node did not answer the health request." />
        <EmptyState title="Could not read the health report" body={`${h.error?.message ?? 'No answer'}. An older FluxVM daemon does not have this page's data; run fluxctl cluster status on the machine instead.`} action={<Button onClick={() => void copy('fluxctl cluster status')}><Copy size={14} /> Copy as fluxctl</Button>} />
        <div className="fx-section"><CheckMySetup notify={notify} /></div>
        <div className="fx-section"><SelfTestCard notify={notify} /></div>
      <div className="fx-section"><UpdatesCard notify={notify} /></div>
        <div className="fx-section"><SupportBundle notify={notify} /></div>
      </>
    );
  }
  const d = h.data;
  return (
    <>
      <Hero eyebrow="Home" title={d.headline} lede={d.capacity.summary}>
        <Pill tone={tone(d.light)}>{lightWord(d.light)}</Pill>
        <Button onClick={() => void copy('fluxctl cluster status')}><Copy size={14} /> Copy: fluxctl cluster status</Button>
        <Button onClick={() => setStart((v) => !v)}><Rocket size={14} /> Get started</Button>
      </Hero>
      {start ? <Reveal><GetStarted notify={notify} /></Reveal> : null}
      <HomeTiles d={d} />
      <Reveal>
        <NextActionBar d={d} notify={notify} />
      </Reveal>
      <SetupHomeCard />
      <HomeDashboard d={d} notify={notify} />
      {d.items.length ? <div className="fx-section"><Card title="Across the cluster"><ul className="fx-feed">{d.items.map((i) => <ItemRow key={i.id} i={i} notify={notify} />)}</ul></Card></div> : null}
      <div className="fx-grid cols-2 fx-section">
        {d.machines.map((m, n) => <Reveal key={m.name} delay={n * 60}><Machine m={m} notify={notify} /></Reveal>)}
      </div>
      <HomeHostCards />
      <MacHomeCard notify={notify} />
      <BackupsCard notify={notify} />
      <KubeOpsCard notify={notify} />
      <div className="fx-section"><CheckMySetup notify={notify} /></div>
      <div className="fx-section"><SelfTestCard notify={notify} /></div>
      <div className="fx-section"><AgentsCard notify={notify} /></div>
      <div className="fx-section"><UpdatesCard notify={notify} /></div>
      <div className="fx-section"><SupportBundle notify={notify} /></div>
      <p className="fx-muted fx-section">This page shows the node you are connected to. For every Mac of a fleet, run <code className="fx-mono">fluxctl cluster status -f inventory.yaml</code>.</p>
    </>
  );
}
