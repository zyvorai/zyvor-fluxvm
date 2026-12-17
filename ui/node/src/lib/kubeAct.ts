// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { api } from '@fluxvm/ui-core';
import type { Notify } from '../App';
import { type KubeVerb, type WorkloadKind, actionToast } from './kube';

const e = encodeURIComponent;
export type KubeTarget = { pod: { ns: string; name: string } } | { workload: { ns: string; kind: WorkloadKind; name: string }; action: 'scale' | 'restart' } | { node: string; action: 'cordon' | 'uncordon' };

/** POSTs one cluster action: delete a pod, restart or scale a workload, cordon or uncordon a node. Each route is spelled out so the
 *  coverage table can see the UI calls it (the same paths `actionPath` builds). */
export function postKubeAction(cluster: string, what: KubeTarget, body?: unknown): Promise<unknown> {
  const c = e(cluster);
  if ('pod' in what) return api.post(`/v1/kube/${c}/pods/${e(what.pod.ns)}/${e(what.pod.name)}/delete`, body);
  if ('workload' in what) {
    const w = what.workload;
    return what.action === 'scale'
      ? api.post(`/v1/kube/${c}/workloads/${e(w.ns)}/${w.kind}/${e(w.name)}/scale`, body)
      : api.post(`/v1/kube/${c}/workloads/${e(w.ns)}/${w.kind}/${e(w.name)}/restart`, body);
  }
  const verb = what.action; // `cordon` or `uncordon`: the route's `{what}` segment
  return api.post(`/v1/kube/${c}/nodes/${e(what.node)}/${verb}`, body);
}

/** Does a cluster action and tells the user the outcome either way; true when the cluster accepted it. */
export async function kubeAct(cluster: string, what: KubeTarget, subject: string, verb: KubeVerb, notify: Notify, body?: unknown, replicas?: number): Promise<boolean> {
  try {
    await postKubeAction(cluster, what, body);
    notify(actionToast(subject, verb, replicas));
    return true;
  } catch (err) {
    notify(`${subject}: ${(err as Error).message}`, 'bad');
    return false;
  }
}
