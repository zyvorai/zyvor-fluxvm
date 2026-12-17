// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import { type EnvironmentView, type HostDetails, barTone, dockerGuidance, environmentLine, environmentProblem, fmtBytes, fmtUptime, hostRuntimes, hostText, joinNames, kubeGuidance, noKubeBody, usedFraction, verdictTone } from './environment';

// The goldens are written by Rust tests (cargo test ... environment_golden / golden_linux / golden_macos): the same bytes the
// daemon's structs serialise to. If the Rust shape changes these files change, and this suite shows what breaks.
const golden = <T>(name: string): T => JSON.parse(fs.readFileSync(path.resolve(process.cwd(), '../dev/fixture', name), 'utf8')) as T;
export const env = (): EnvironmentView => golden<EnvironmentView>('environment-linux.json');

describe('the real shapes', () => {
  it('environment has what the UI reads, with the right types', () => {
    const e = env();
    expect(typeof e.schema).toBe('number');
    expect(['linux', 'macos']).toContain(e.platform);
    for (const f of [...e.kubernetes, ...e.runtimes]) {
      expect(typeof f.name).toBe('string');
      expect(['fluxvm', 'host']).toContain(f.managed_by);
      expect(Array.isArray(f.detected_by)).toBe(true);
      expect(f.version === null || typeof f.version === 'string').toBe(true);
      expect(Array.isArray(f.units) && Array.isArray(f.paths)).toBe(true);
    }
    expect(e.kubernetes[0]?.flavor).toBe('kubeza');
  });
  it.each(['host-details-linux.json', 'host-details-macos.json'])('%s has every section', (n) => {
    const d = golden<HostDetails>(n);
    for (const k of ['system', 'cpu', 'memory', 'load', 'virtualization', 'storage', 'readiness'] as const) expect(typeof d[k]).toBe('object');
    for (const k of ['network', 'pci', 'tools', 'unknown'] as const) expect(Array.isArray(d[k])).toBe(true);
    expect(Boolean(d.linux) !== Boolean(d.macos)).toBe(true);
    expect(typeof hostText(d)).toBe('string');
  });
  it('linux has no Mac facts and the Mac has no IOMMU', () => {
    const l = golden<HostDetails>('host-details-linux.json');
    const m = golden<HostDetails>('host-details-macos.json');
    expect(l.macos).toBeNull();
    expect(m.linux).toBeNull();
    expect(hostText(m)).not.toMatch(/IOMMU|KVM/);
    expect(hostText(l)).toMatch(/IOMMU groups: 11/);
  });
});

describe('wording', () => {
  it('names the Kubeza cluster as read-only and points at fluxctl kube up', () => {
    const e = env();
    const k = e.kubernetes[0]!;
    expect(kubeGuidance(k, 0)).toBe('A Kubeza (k3s) cluster is running on this host. FluxVM did not create it, so it is shown read-only. Use fluxctl kube up to create one that FluxVM manages.');
    expect(kubeGuidance(k, 1)).not.toMatch(/kube up/);
    expect(noKubeBody(e)).toMatch(/Kubeza \(k3s\) is present on this host and shown below, read-only/);
    expect(noKubeBody(null)).toMatch(/fluxctl kube up/);
    expect(noKubeBody({ ...e, kubernetes: [] })).toMatch(/none was found on this host/);
  });
  it('says what the Docker page needs', () => {
    const e = env();
    expect(hostRuntimes(e).map((r) => r.name)).toEqual(['Podman', 'containerd', 'containerd (embedded in k3s)']);
    expect(dockerGuidance(e)).toBe('No Docker engine VM. Podman, containerd and containerd (embedded in k3s) were found on this host (not managed by FluxVM). Create FluxVM\'s engine with fluxctl docker up, then docker build runs on it; builds appear here.');
    expect(dockerGuidance({ ...e, platform: 'macos', runtimes: [] })).toMatch(/No other container runtime was found on this Mac/);
    expect(environmentLine(e)).toMatch(/^Kubeza \(k3s\) v1\.36\.6\+k3s1 \(running\) · Podman/);
  });
  it('turns request failures into plain words', () => {
    expect(environmentProblem({ status: 404, message: 'x' }).kind).toBe('old-daemon');
    expect(environmentProblem({ status: 404, message: 'x' }).text).toMatch(/older than Studio/);
    expect(environmentProblem({ status: 403, message: 'x' }).kind).toBe('forbidden');
    expect(environmentProblem({ status: 502, message: 'boom' }).text).toMatch(/boom/);
  });
  it('formats', () => {
    expect(joinNames(['a'])).toBe('a');
    expect(joinNames(['a', 'b'])).toBe('a and b');
    expect(fmtBytes(468 * 1024 ** 3)).toBe('468 GiB');
    expect(fmtBytes(null)).toBe('unknown');
    expect(fmtUptime(518400)).toBe('6d 0h');
    expect(usedFraction(100, 25)).toBe(0.75);
    expect(usedFraction(null, 1)).toBeNull();
    expect(barTone(0.95)).toBe('bad');
    expect(barTone(null)).toBe('idle');
    expect(verdictTone('not-ready')).toBe('bad');
  });
});
