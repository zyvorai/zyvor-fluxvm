// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import type { Vm } from '@fluxvm/ui-core';

export type Filter = 'all' | 'running' | 'stopped' | 'failed';

/** Whether a machine in `status` belongs under a state filter (paused counts as stopped, as the list always did). */
export const inFilter = (status: string, f: Filter): boolean =>
  f === 'all' ? true : f === 'stopped' ? status === 'stopped' || status === 'paused' : status === f;

/** How many machines each state filter would show, so a button can say "Running 3" before it is clicked. */
export const filterCounts = (vms: Pick<Vm, 'status'>[]): Record<Filter, number> => ({
  all: vms.length,
  running: vms.filter((v) => inFilter(v.status, 'running')).length,
  stopped: vms.filter((v) => inFilter(v.status, 'stopped')).length,
  failed: vms.filter((v) => inFilter(v.status, 'failed')).length,
});

/** The Kubernetes cluster a machine is a node of, by the same rule the stacks row uses (`fluxvm.kube` is a name, or `1` for "this one"). */
export const kubeClusterOf = (vm: Pick<Vm, 'name' | 'labels'>): string | undefined => {
  const k = vm.labels?.['fluxvm.kube'];
  return k ? (k === '1' ? vm.name : k) : undefined;
};

/** What deleting this machine will cost, in plain words, for the confirm dialog. Empty when it is just a stopped machine. */
export const deleteWarnings = (vm: Pick<Vm, 'name' | 'status' | 'labels'>): string[] => {
  const w: string[] = [];
  if (vm.status === 'running' || vm.status === 'paused') w.push('It is not stopped: anything held only in its memory is lost.');
  const cluster = kubeClusterOf(vm);
  if (cluster) {
    w.push(`It is a node of the Kubernetes cluster ${cluster}. Deleting one node breaks that cluster. To remove the whole cluster use fluxctl kube down --purge (or fluxctl kube cluster delete).`);
  }
  const stack = vm.labels?.['fluxvm.stack'];
  if (stack) w.push(`It belongs to the stack ${stack}: the other machines in it keep running but may lose a service they use.`);
  return w;
};
