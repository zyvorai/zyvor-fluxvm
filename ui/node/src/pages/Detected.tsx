// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// "Detected on this host": the Kubernetes and container runtimes that exist on the machine but that FluxVM did not
// create (GET /v1/environment). Read-only; the words say so. Own file with small mount points so the Kubernetes, Docker
// and Home pages stay easy to merge.
import type { ReactNode } from 'react';
import { Card, EmptyState, Pill, Skeleton, api, navigate, usePoll } from '@fluxvm/ui-core';
import { type EnvironmentView, type Finding, dockerGuidance, environmentLine, environmentProblem, fluxvmEngine, fluxvmKube, hostKube, hostRuntimes, hostTools, joinNames, kubeGuidance, machineWord, noKubeBody, stateTone, stateWord } from '../lib/environment';
import './detect.css';

/** The environment, polled every 10 s (the daemon caches the scan for the same time). */
export function useEnvironment() {
  const e = usePoll(async () => await api.get<EnvironmentView>('/v1/environment'), 10000);
  const err = e.error as (Error & { status?: number }) | null;
  return { env: e.data, loading: e.loading, problem: err && !e.data ? environmentProblem(err) : null };
}

function Row({ f, children }: { f: Finding; children?: ReactNode }) {
  return (
    <li className="dt-row">
      <div className="dt-head">
        <b>{f.name}</b>
        {f.version ? <span className="fx-mono dt-ver">{f.version}</span> : null}
        <Pill tone={stateTone(f.state)}>{stateWord(f)}</Pill>
        {f.nodes != null ? <span className="fx-muted">{f.ready_nodes != null ? `${f.ready_nodes}/${f.nodes} nodes ready` : `${f.nodes} node${f.nodes === 1 ? '' : 's'}`}</span> : null}
      </div>
      {f.note ? <p className="fx-muted dt-note">{f.note}</p> : f.state === 'running' && f.kind === 'kubernetes' && !f.version ? <p className="fx-muted dt-note">Running, version unknown.</p> : null}
      <p className="fx-muted dt-how">Found by: {f.detected_by.join('; ') || 'unknown'}. Not managed by FluxVM.</p>
      {children}
    </li>
  );
}

function Problem({ text, kind }: { text: string; kind: string }) {
  return <p className="fx-muted" role={kind === 'error' ? 'alert' : undefined} data-testid="detect-problem">{text}</p>;
}

/** The card for the Kubernetes page (`scope="kube"`) or the Docker page (`scope="docker"`). */
export function DetectedOnHost({ scope }: { scope: 'kube' | 'docker' }) {
  const { env, loading, problem } = useEnvironment();
  return (
    <div className="fx-section" data-testid={`detected-${scope}`}>
      <Card title="Detected on this host" action={env ? <span className="fx-muted">read-only</span> : undefined}>
        {loading && !env && !problem ? <Skeleton h={60} /> : problem ? <Problem {...problem} /> : env ? <DetectedBody env={env} scope={scope} /> : null}
      </Card>
    </div>
  );
}

function DetectedBody({ env, scope }: { env: EnvironmentView; scope: 'kube' | 'docker' }) {
  if (!env.enabled) return <p className="fx-muted">Detection is turned off in this daemon's config ([detect] enabled = false).</p>;
  const kube = hostKube(env);
  const rts = hostRuntimes(env);
  const tools = hostTools(env);
  const own = fluxvmKube(env).length;
  if (scope === 'kube') {
    return kube.length ? (
      <ul className="dt-list">
        {kube.map((k) => (
          <Row key={k.id} f={k}>
            <p>{kubeGuidance(k, own)}</p>
          </Row>
        ))}
      </ul>
    ) : (
      <p className="fx-muted">No Kubernetes (k3s, Kubeza, RKE2, k0s, MicroK8s, kubeadm) was found running or installed on this {machineWord(env.platform)}.</p>
    );
  }
  return (
    <>
      <p>{fluxvmEngine(env) ? `FluxVM's own engine VM is ${fluxvmEngine(env)?.state}. The runtimes below were found on this ${machineWord(env.platform)} and are not managed by FluxVM.` : dockerGuidance(env)}</p>
      {rts.length ? <ul className="dt-list">{rts.map((r) => <Row key={r.id} f={r} />)}</ul> : null}
      {tools.length ? <p className="fx-muted">Client tools found: {tools.map((t) => (t.version ? `${t.name} ${t.version}` : t.name)).join(', ')}.</p> : null}
    </>
  );
}

/** Replaces "No Kubernetes clusters": honest about what exists on the host. */
export function NoKubernetes() {
  const { env } = useEnvironment();
  return (
    <>
      <Card><EmptyState title="FluxVM manages no Kubernetes cluster" body={noKubeBody(env)} /></Card>
      <DetectedOnHost scope="kube" />
    </>
  );
}

/** Replaces the bare "No Docker engine" empty state. */
export function NoDockerEngine({ title, body }: { title: string; body: string }) {
  const { env } = useEnvironment();
  return (
    <>
      <Card><EmptyState title={title} body={env && !fluxvmEngine(env) ? `${body} ${dockerGuidance(env).replace(/^No Docker engine VM\. /, '')}` : body} /></Card>
      <DetectedOnHost scope="docker" />
    </>
  );
}

/** Small Home card. */
export function DetectedHomeCard() {
  const { env, loading, problem } = useEnvironment();
  if (loading && !env && !problem) return null;
  if (problem) return problem.kind === 'old-daemon' ? <div className="fx-section"><Card title="Detected on this host"><Problem {...problem} /></Card></div> : null;
  if (!env || !env.enabled) return null;
  const line = environmentLine(env);
  const k = hostKube(env);
  const own = fluxvmKube(env).length;
  return (
    <div className="fx-section" data-testid="detected-home">
      <Card title="Detected on this host" action={<span className="fx-muted">read-only</span>}>
        {line ? (
          <>
            <p>{line}</p>
            {k.length && !own ? <p className="fx-muted">{kubeGuidance(k[0] as Finding, 0)}</p> : null}
            <p className="fx-muted"><a href="#/kubernetes" onClick={(e) => { e.preventDefault(); navigate('/kubernetes'); }}>Kubernetes</a> · <a href="#/docker" onClick={(e) => { e.preventDefault(); navigate('/docker'); }}>Docker</a></p>
          </>
        ) : (
          <p className="fx-muted">No Kubernetes or container runtime was found on this {machineWord(env.platform)} besides what FluxVM manages ({joinNames([...fluxvmKube(env).map((f) => f.name), ...(fluxvmEngine(env) ? ['its Docker engine'] : [])]) || 'nothing yet'}).</p>
        )}
      </Card>
    </div>
  );
}
