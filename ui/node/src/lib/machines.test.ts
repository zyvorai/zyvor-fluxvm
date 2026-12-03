// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import { describe, expect, it } from 'vitest';
import { deleteWarnings, filterCounts, inFilter, kubeClusterOf } from './machines';

const vm = (status: string, labels?: Record<string, string>, name = 'm1') => ({ name, status, labels });

describe('machine state filters', () => {
  it('counts paused machines as stopped', () => {
    expect(inFilter('paused', 'stopped')).toBe(true);
    expect(inFilter('paused', 'running')).toBe(false);
    expect(inFilter('failed', 'all')).toBe(true);
  });
  it('counts each filter', () => {
    const c = filterCounts([vm('running'), vm('running'), vm('stopped'), vm('paused'), vm('failed')]);
    expect(c).toEqual({ all: 5, running: 2, stopped: 2, failed: 1 });
  });
  it('is all zero for no machines', () => {
    expect(filterCounts([])).toEqual({ all: 0, running: 0, stopped: 0, failed: 0 });
  });
});

describe('delete warnings', () => {
  it('says nothing for a stopped, unlabelled machine', () => {
    expect(deleteWarnings(vm('stopped'))).toEqual([]);
  });
  it('warns that a running machine loses its memory', () => {
    expect(deleteWarnings(vm('running'))).toHaveLength(1);
    expect(deleteWarnings(vm('paused'))[0]).toContain('memory');
  });
  it('warns that deleting a kube node breaks the cluster and names the right command', () => {
    const w = deleteWarnings(vm('stopped', { 'fluxvm.kube': 'prod' }));
    expect(w).toHaveLength(1);
    expect(w[0]).toContain('cluster prod');
    expect(w[0]).toContain('fluxctl kube down --purge');
  });
  it('names the machine itself when the kube label is 1', () => {
    expect(kubeClusterOf(vm('running', { 'fluxvm.kube': '1' }, 'fluxvm-kube'))).toBe('fluxvm-kube');
    expect(kubeClusterOf(vm('running'))).toBeUndefined();
  });
  it('warns about a stack and stacks the warnings', () => {
    const w = deleteWarnings(vm('running', { 'fluxvm.stack': 'web', 'fluxvm.kube': 'c1' }));
    expect(w).toHaveLength(3);
    expect(w[2]).toContain('stack web');
  });
});
