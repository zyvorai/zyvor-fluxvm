// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// `POST /v1/images/build`: convert a base image on the node and customise it offline (packages, commands, SSH key, services)
// into a new disk file. The same request `fluxctl build-image SPEC.json` reads. Windows customisation and file copy-in stay in the CLI.

export interface BuildDraft { source: string; output: string; format: 'qcow2' | 'raw'; size_gib: string; sha256: string; hostname: string; packages: string; commands: string; services: string; ssh_key: string }
export const emptyBuildDraft = (): BuildDraft => ({ source: '', output: '', format: 'qcow2', size_gib: '', sha256: '', hostname: '', packages: '', commands: '', services: '', ssh_key: '' });
export interface BuildResult { output: string; format: string }

const lines = (s: string): string[] => s.split('\n').map((l) => l.trim()).filter(Boolean);
const words = (s: string): string[] => s.split(/[\s,]+/).map((l) => l.trim()).filter(Boolean);

/** Everything the daemon would refuse the request for, keyed by field, found before sending. */
export function buildProblems(d: BuildDraft): Record<string, string> {
  const p: Record<string, string> = {};
  if (!d.source.trim()) p.source = 'Give the base image: an https:// URL or an absolute path on the node.';
  else if (!/^https?:\/\/\S+$/.test(d.source.trim()) && !d.source.trim().startsWith('/')) p.source = 'Use an https:// URL or an absolute path on the node.';
  if (!d.output.trim()) p.output = 'Say where to write the new image (an absolute path on the node).';
  else if (!d.output.trim().startsWith('/')) p.output = 'Use an absolute path on the node.';
  if (d.size_gib.trim() && !/^[1-9]\d*$/.test(d.size_gib.trim())) p.size_gib = 'A whole number of GiB, at least 1, or leave it empty to keep the size.';
  if (d.sha256.trim() && !/^[0-9a-fA-F]{64}$/.test(d.sha256.trim())) p.sha256 = 'A SHA-256 is 64 hexadecimal characters.';
  if (d.hostname.trim() && !/^[A-Za-z0-9]([A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$/.test(d.hostname.trim())) p.hostname = 'Letters, digits, dot and dash.';
  if (d.ssh_key.trim() && !/^(ssh-|ecdsa-|sk-)\S+\s+\S+/.test(d.ssh_key.trim())) p.ssh_key = 'Paste a public key (ssh-ed25519 AAAA...). Never a private key.';
  if (/PRIVATE KEY/.test(d.ssh_key)) p.ssh_key = 'That is a private key. Paste the public key (the .pub file) only.';
  return p;
}

export function buildBody(d: BuildDraft): Record<string, unknown> {
  const b: Record<string, unknown> = { source: d.source.trim(), output: d.output.trim(), format: d.format };
  if (d.size_gib.trim()) b.size_gib = Number(d.size_gib);
  if (d.sha256.trim()) b.sha256 = d.sha256.trim().toLowerCase();
  if (d.hostname.trim()) b.hostname = d.hostname.trim();
  if (words(d.packages).length) b.packages = words(d.packages);
  if (lines(d.commands).length) b.commands = lines(d.commands);
  if (words(d.services).length) b.enable_services = words(d.services);
  if (d.ssh_key.trim()) b.ssh_key = d.ssh_key.trim();
  return b;
}

/** The sentence before the build: what it will do, so the person knows what runs and where it writes. */
export function buildSummary(d: BuildDraft): string {
  const n = lines(d.commands).length;
  const parts = [`write ${d.output.trim() || 'the output'} (${d.format})`];
  if (words(d.packages).length) parts.push(`install ${words(d.packages).length} package${words(d.packages).length === 1 ? '' : 's'}`);
  if (n) parts.push(`run ${n} command${n === 1 ? '' : 's'} as root inside the image`);
  if (words(d.services).length) parts.push(`enable ${words(d.services).join(', ')}`);
  return `This will read ${d.source.trim() || 'the base image'} and ${parts.join(', ')}. It runs on the node, can take several minutes, and does not touch any machine.`;
}

export const BUILD_COMMAND = 'fluxctl build-image spec.json';
