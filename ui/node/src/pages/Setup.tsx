// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The first-run wizard (`#/setup`): after an install, what is ready, what was found, whether sign-in exists, how this daemon is
// reached, and the exact commands to finish each missing step. READ-ONLY: it reads existing endpoints and shows commands. It has
// no input field and never asks for or shows a password or token; creating a user stays `fluxctl user add` (hidden prompt).
import { useState } from 'react';
import { ArrowRight, Copy, X } from 'lucide-react';
import { Button, Card, Hero, Pill, Skeleton, api, navigate, usePoll } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type EnvironmentView, type HostDetails, environmentLine, hostRuntimes, hostKube, stateWord, verdictTone, verdictWord } from '../lib/environment';
import { type SessionInfo, type SetupStatus, HIDE_KEY, addUserCommand, publishApplyCommand, publishPlanCommand, reachAdvice, restartCommand, setupIncomplete, signInState, signInStep, hostStep, stepTone, stepWord, tunnelCommand, tunnelUrl, type StepState } from '../lib/setup';
import { ReadinessCard } from './HostDetails';
import './setup.css';

type Err = (Error & { status?: number }) | null;

/** The four reads. Each can fail on its own (an older daemon has no `/v1/setup/status`), and the page says which. */
export function useSetupFacts(ms = 15000) {
  const session = usePoll(() => api.get<SessionInfo>('/v1/auth/session'), ms);
  const status = usePoll(() => api.get<SetupStatus>('/v1/setup/status'), ms);
  const host = usePoll(() => api.get<HostDetails>('/v1/host/details'), ms);
  const env = usePoll(() => api.get<EnvironmentView>('/v1/environment'), ms);
  return { session, status, host, env };
}

function Cmd({ cmd, notify, note }: { cmd: string; notify: Notify; note?: string }) {
  const copy = () => navigator.clipboard.writeText(cmd).then(() => notify('Copied: ' + cmd), () => notify('Copy blocked by the browser', 'bad'));
  return (
    <div className="su-cmd">
      <code className="fx-mono" data-testid="setup-cmd">{cmd}</code>
      <Button size="sm" variant="ghost" aria-label={`Copy: ${cmd}`} onClick={() => void copy()}><Copy size={14} /></Button>
      {note ? <span className="fx-muted su-note">{note}</span> : null}
    </div>
  );
}

function StepCard({ n, title, state, children }: { n: number; title: string; state: StepState; children: React.ReactNode }) {
  return (
    <div className="fx-section" data-testid={`setup-step-${n}`} data-state={state}>
      <Card title={`${n}. ${title}`} action={<Pill tone={stepTone(state)}>{stepWord(state)}</Pill>}>{children}</Card>
    </div>
  );
}

const problem = (what: string, e: Err) => (e?.status === 404 ? `This daemon is older than Studio's setup page and cannot report ${what}. Upgrade it (fluxctl upgrade), or use the commands below.` : `Could not read ${what}: ${e?.message ?? 'no answer'}.`);

export function SetupPage({ notify }: { notify: Notify }) {
  const { session, status, host, env } = useSetupFacts();
  const loading = (session.loading && !session.data) || (status.loading && !status.data && !status.error) || (host.loading && !host.data && !host.error);
  if (loading) return <><Hero eyebrow="Setup" title="Checking this machine" lede="One moment." /><Skeleton h={160} /></>;

  const st = status.data;
  const hd = host.data;
  const si = signInState(session.data);
  const platform = st?.platform ?? hd?.platform ?? env.data?.platform ?? 'linux';
  const manager = st?.service_manager ?? (platform === 'macos' ? 'launchd' : 'systemd');
  const listen = st?.listen ?? '127.0.0.1:7788';
  const hostName = hd?.system.hostname ?? 'HOST';
  const reach = st ? reachAdvice(st) : null;
  const incomplete = setupIncomplete(hd?.readiness.verdict ?? null, si);

  return (
    <>
      <Hero eyebrow="Setup" title="Finish setting up" accent="FluxVM Studio" lede="What is ready on this machine and what is left, with the exact command for each step. This page only reads: it never asks for a password or a token.">
        <Pill tone={incomplete ? 'warn' : 'ok'}>{incomplete ? 'Setup not finished' : 'Setup finished'}</Pill>
        {st ? <span className="fx-muted">daemon {st.version}</span> : null}
      </Hero>

      <StepCard n={1} title="Is this machine ready to run VMs?" state={hostStep(hd?.readiness.verdict ?? null)}>
        {hd ? (
          <>
            <p><Pill tone={verdictTone(hd.readiness.verdict)}>{verdictWord(hd.readiness.verdict)}</Pill></p>
            <ReadinessCard d={hd} notify={notify} />
            <p className="fx-muted"><a href="#/host" onClick={(e) => { e.preventDefault(); navigate('/host'); }}>All host details</a></p>
          </>
        ) : <p className="fx-muted" data-testid="setup-host-problem">{problem('host readiness', host.error as Err)}</p>}
      </StepCard>

      <StepCard n={2} title="What was found on this machine" state={env.data ? 'done' : 'unknown'}>
        {env.data ? (
          !env.data.enabled ? <p className="fx-muted">Detection is switched off on this daemon (<code className="fx-mono">[detect] enabled = false</code>).</p> : (
            <>
              <p>{environmentLine(env.data) || `No Kubernetes or container runtime was found besides what FluxVM manages.`}</p>
              {[...hostKube(env.data), ...hostRuntimes(env.data)].length ? (
                <ul className="fx-feed">{[...hostKube(env.data), ...hostRuntimes(env.data)].map((f) => <li key={f.id}><Pill tone="idle">{stateWord(f)}</Pill><span>{f.name}{f.version ? ` ${f.version}` : ''}</span></li>)}</ul>
              ) : null}
              {env.data.summary.map((s) => <p key={s} className="fx-muted">{s}</p>)}
              <p className="fx-muted">Read-only: these were not created by FluxVM and Studio never changes them.</p>
            </>
          )
        ) : <p className="fx-muted" data-testid="setup-env-problem">{problem('what was detected', env.error as Err)}</p>}
      </StepCard>

      <StepCard n={3} title="Sign-in" state={signInStep(si)}>
        {si === 'on' ? <p>Sign-in is on and has at least one user. Add more people with <code className="fx-mono">fluxctl user add NAME --role read-only</code>.</p> : null}
        {si === 'first-user' ? <p>Password sign-in is set up but <b>nobody has been added yet</b>, so Studio cannot be signed in to. Create the first administrator, then restart the daemon once.</p> : null}
        {si === 'off' ? <p>Studio has no sign-in on this daemon.{st?.listen_loopback ? ' While it listens only on loopback, anyone using this machine is an anonymous admin; that is fine for one person.' : ''} Add a login before anyone else can reach it.{st && st.auth.tokens + (st.auth.oidc ? 1 : 0) > 0 ? ' API tokens or OIDC are configured; those are for programs and do not give Studio a login.' : ''}</p> : null}
        {si == null ? <p className="fx-muted">{problem('the sign-in state', session.error as Err)}</p> : null}
        {session.data?.login_blocked_reason ? <p className="fx-muted" role="alert">Sign-in is blocked: {session.data.login_blocked_reason}</p> : null}
        {si !== 'on' ? (
          <>
            <p className="fx-muted">1. Create the first administrator. The password is typed at a hidden prompt on the machine and never appears here, in a file or in your shell history:</p>
            <Cmd cmd={addUserCommand(platform)} notify={notify} />
            <p className="fx-muted">2. Restart the daemon once. It decides whether sign-in is on when it starts:</p>
            <Cmd cmd={restartCommand(manager, platform)} notify={notify} note={manager === 'launchd' ? 'macOS: the LaunchAgent of your own user (fluxctl service install)' : 'Linux: the systemd service'} />
            <p className="fx-muted">3. Reload this page. This step turns Done when sign-in is on. Users added later need no restart.</p>
          </>
        ) : null}
      </StepCard>

      <StepCard n={4} title="How to reach Studio" state={st ? 'done' : 'unknown'}>
        {st && reach ? (
          <>
            <ul className="fx-feed">
              <li><Pill tone="idle">Listen</Pill><span><code className="fx-mono">{st.listen}</code> {st.listen_loopback ? '(loopback: this machine only)' : '(reachable from the network)'}</span></li>
              <li><Pill tone={st.tls.enabled || st.tls.trusted_proxy ? 'ok' : st.listen_loopback ? 'idle' : 'warn'}>TLS</Pill><span>{st.tls.enabled ? `The daemon terminates TLS${st.tls.mtls ? ' and requires client certificates' : ''}.` : st.tls.trusted_proxy ? 'A trusted proxy or gateway in front terminates TLS.' : 'None: plain HTTP.'}</span></li>
            </ul>
            <p>{reach.text}</p>
            <h3 className="su-h">From your laptop: ssh tunnel (nothing is published)</h3>
            <Cmd cmd={tunnelCommand(st.listen, hostName)} notify={notify} note={`Leave it running, then open ${tunnelUrl(st.listen)}. Replace USER${hostName === 'HOST' ? ' and HOST' : ''}.`} />
            <h3 className="su-h">For other people: HTTPS in front of the daemon</h3>
            {platform === 'macos' ? (
              <p className="fx-muted">On a Mac, publish with a reverse proxy such as Caddy by hand: see docs/studio-access.md, section &quot;Reverse proxy by hand&quot;.</p>
            ) : (
              <>
                <Cmd cmd={publishPlanCommand()} notify={notify} note="The plan: changes nothing. Use --mode gateway on a Kubernetes node." />
                <Cmd cmd={publishApplyCommand()} notify={notify} note="Applies it: sets up sign-in, a TLS proxy, a firewall rule and a service token, and prompts for the first admin password." />
              </>
            )}
            <p className="fx-muted">Prefer a VPN or an allow-list over an open address: Studio can create and delete machines.</p>
          </>
        ) : <p className="fx-muted" data-testid="setup-status-problem">{problem('how it is reached', status.error as Err)} The ssh tunnel works either way: <code className="fx-mono">{tunnelCommand(listen, hostName)}</code></p>}
      </StepCard>

      <p className="fx-muted fx-section">Details for every case: docs/studio-access.md. To check that every page works against this daemon, run the <a href="#/studio-test" onClick={(e) => { e.preventDefault(); navigate('/studio-test'); }}>self-test</a>.</p>
    </>
  );
}

/** Home: a short card that links to the wizard while setup is incomplete. It can be hidden on this browser. */
export function SetupHomeCard() {
  const { session, status, host } = useSetupFacts(30000);
  const [hidden, setHidden] = useState(() => { try { return localStorage.getItem(HIDE_KEY) === '1'; } catch { return false; } });
  const si = signInState(session.data);
  const verdict = host.data?.readiness.verdict ?? null;
  if (hidden || !setupIncomplete(verdict, si)) return null;
  const todo: string[] = [];
  if (hostStep(verdict) === 'todo') todo.push('this machine is not ready to run VMs');
  if (si === 'first-user') todo.push('nobody can sign in yet: create the first user');
  if (si === 'off') todo.push(status.data && !status.data.listen_loopback ? 'Studio has no sign-in and listens on the network' : 'Studio has no sign-in');
  const hide = () => { try { localStorage.setItem(HIDE_KEY, '1'); } catch { /* private mode */ } setHidden(true); };
  return (
    <div className="fx-section" data-testid="setup-home">
      <Card title="Finish setting up" action={<Button size="sm" variant="ghost" aria-label="Hide this card" onClick={hide}><X size={14} /></Button>}>
        <p>{todo.join('; ')}.</p>
        <Button variant="primary" onClick={() => navigate('/setup')}>Open the setup guide <ArrowRight size={14} aria-hidden /></Button>
      </Card>
    </div>
  );
}
