// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Pure helpers behind the machine drawer's tool tabs (power and lifecycle, resources, snapshots and backups, guest tools,
// security, advanced): the request each form sends, and why a form cannot be sent yet. No React and no fetch, so it is unit-tested.
// Every validator returns '' when the input is fine, else a sentence for the person, in the daemon's own terms.

import type { Item } from './search';

export const enc = encodeURIComponent;
const whole = (s: string): boolean => /^\d+$/.test(s.trim());
const asNum = (s: string): number => Number(s.trim());

// ---- which tab -------------------------------------------------------------------------------------------------------------
export type DrawerTab = 'overview' | 'metrics' | 'network' | 'resources' | 'guest' | 'protect' | 'power' | 'security' | 'logs' | 'events' | 'advanced';
export const TAB_LABEL: Record<DrawerTab, string> = {
  overview: 'Overview', metrics: 'Metrics', network: 'Network', resources: 'Resources', guest: 'Guest tools', protect: 'Snapshots and backups',
  power: 'Power and lifecycle', security: 'Security and access', logs: 'Logs', events: 'Events', advanced: 'Advanced',
};
export const TAB_ORDER: DrawerTab[] = ['overview', 'metrics', 'network', 'resources', 'guest', 'protect', 'power', 'security', 'logs', 'events', 'advanced'];
export const TAB_HELP: Partial<Record<DrawerTab, string>> = {
  resources: 'Live resize (CPU, memory, balloon, limits, disk speed) and what the host gave the machine',
  guest: 'Commands, files, users, keys, firewall and clock through the guest agent',
  protect: 'Checkpoints, backups, branches and changed-block backups',
  power: 'Start, pause, hibernate, freeze, fork, rename and save as a template',
  security: 'Attestation, guard policy, console sign-in, outbound rules and Mac devices',
  advanced: 'Diagnostics bundles, live-migration tuning and long-running operations',
};
export const isTab = (s: string | null | undefined): s is DrawerTab => !!s && (TAB_ORDER as string[]).includes(s);

/** Machine tools for the command palette: "Snapshots and backups · web-01" opens that tab of that machine. */
export function machineToolItems(vms: { id: string; name: string }[], max = 40): Item[] {
  const tools: DrawerTab[] = ['resources', 'guest', 'protect', 'power', 'security', 'advanced'];
  return vms.slice(0, max).flatMap((v) => tools.map((t): Item => ({ id: `tool:${v.id}:${t}`, kind: 'page', title: `${TAB_LABEL[t]} · ${v.name}`, sub: TAB_HELP[t] ?? '', terms: [v.name, TAB_LABEL[t], 'machine tool'], ports: [], to: `/machines?vm=${v.id}&tab=${t}`, cmd: '' })));
}

// ---- power ---------------------------------------------------------------------------------------------------------------
export type PowerOp = 'start' | 'stop' | 'restart' | 'pause' | 'resume' | 'kill' | 'freeze' | 'thaw' | 'hibernate';
export interface PowerFacts { status: string; backend: string; hibernated?: boolean }
/** Which of the extra power actions the machine's state allows, with the reason for each one that is off. */
export function powerOptions(f: PowerFacts): Record<'kill' | 'hibernate' | 'discard' | 'freeze' | 'thaw', { ok: boolean; why: string }> {
  const live = f.status === 'running' || f.status === 'paused';
  const qemu = f.backend === 'qemu';
  return {
    kill: live || f.status === 'creating' ? { ok: true, why: '' } : { ok: false, why: 'The machine is not running.' },
    hibernate: f.status === 'running' && qemu ? { ok: true, why: '' } : { ok: false, why: f.status !== 'running' ? 'Only a running machine can be hibernated.' : 'Hibernation saves QEMU device state, so it needs a QEMU machine.' },
    discard: f.hibernated || f.status === 'hibernated' ? { ok: true, why: '' } : { ok: false, why: 'The machine has no saved hibernation state.' },
    freeze: f.status === 'running' && qemu ? { ok: true, why: '' } : { ok: false, why: !qemu ? 'Freeze is only available for QEMU machines. Use Pause in the header instead.' : 'Only a running machine can be frozen.' },
    thaw: f.status === 'running' || f.status === 'paused' ? { ok: true, why: '' } : { ok: false, why: 'The machine is not running.' },
  };
}

/** The sentence that must be typed to confirm a destructive action: the machine's name. */
export const typedOk = (typed: string, expected: string): boolean => !!expected && typed.trim() === expected;

export const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
export const hibernatedIdProblem = (s: string): string => (UUID.test(s.trim()) ? '' : 'Paste the machine id: 36 characters like 3f2c1a7e-0b5d-4c9e-8a21-5d6e7f809a1b.');

export const startFromSnapshotBody = (tag: string, run_async = true) => ({ tag: tag.trim(), async: run_async });

// ---- fork ----------------------------------------------------------------------------------------------------------------
export interface ForkDraft { count: string; prefix: string; hooks: string }
export function forkProblem(d: ForkDraft): string {
  if (!whole(d.count) || asNum(d.count) < 1 || asNum(d.count) > 256) return 'Copies is a whole number from 1 to 256.';
  if (d.prefix.trim() && !/^[a-z0-9][a-z0-9-]{0,40}$/.test(d.prefix.trim())) return 'Name prefix: lowercase letters, digits and dashes.';
  return '';
}
/** One command per line becomes one argv (split on spaces, no shell). */
export const parseHooks = (text: string): string[][] => text.split('\n').map((l) => l.trim()).filter(Boolean).map((l) => l.split(/\s+/));
export const forkBody = (d: ForkDraft) => ({ count: asNum(d.count), ...(d.prefix.trim() ? { name_prefix: d.prefix.trim() } : {}), ...(parseHooks(d.hooks).length ? { hooks: parseHooks(d.hooks) } : {}) });

export interface ForkPlanLike { ok: boolean; count: number; refusals: { code: string; reason: string }[]; predicted: { extra_rss_mib_low: number; extra_rss_mib_high: number; host_available_mib?: number | null; est_total_ms?: number | null } }
export function forkPlanText(p: ForkPlanLike): string {
  if (!p.ok) return `A fork would be refused: ${p.refusals.map((r) => r.reason).join(' ') || 'the daemon gave no reason.'}`;
  const mem = `${p.predicted.extra_rss_mib_low} to ${p.predicted.extra_rss_mib_high} MiB`;
  const time = p.predicted.est_total_ms != null ? `, about ${(p.predicted.est_total_ms / 1000).toFixed(1)} s` : '';
  return `${p.count} ${p.count === 1 ? 'copy' : 'copies'} would start, using about ${mem} more memory${p.predicted.host_available_mib != null ? ` of ${p.predicted.host_available_mib} MiB available` : ''}${time}.`;
}

// ---- rename and labels (PATCH /v1/vms/{id}) -----------------------------------------------------------------------------------
export function nameProblem(name: string): string {
  const n = name.trim();
  if (!n) return 'Give the machine a name.';
  if (n.length > 63) return 'A name is at most 63 characters.';
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(n)) return "Use letters, digits, '.', '_' or '-', starting with a letter or digit.";
  return '';
}
export const labelLines = (labels: Record<string, string> | undefined): string => Object.entries(labels ?? {}).map(([k, v]) => `${k}=${v}`).join('\n');
export function parseLabels(text: string): { labels: Record<string, string>; problem: string } {
  const labels: Record<string, string> = {};
  for (const raw of text.split('\n')) {
    const l = raw.trim();
    if (!l) continue;
    const i = l.indexOf('=');
    if (i < 1) return { labels, problem: `"${l.slice(0, 30)}" is not key=value.` };
    const k = l.slice(0, i).trim();
    const v = l.slice(i + 1).trim();
    if (!/^[A-Za-z0-9][A-Za-z0-9._/-]{0,252}$/.test(k)) return { labels, problem: `Label key "${k.slice(0, 30)}": letters, digits, '.', '_', '-' or '/'.` };
    if (v.length > 253) return { labels, problem: `The value of ${k} is longer than 253 characters.` };
    labels[k] = v;
  }
  return { labels, problem: '' };
}
/** A label removed from the text is sent as null (the daemon's "delete this key"); unchanged ones are left out. Null when nothing changed. */
export function patchBody(was: { name: string; labels?: Record<string, string> }, next: { name: string; labelsText: string }): { name?: string; labels?: Record<string, string | null> } | null {
  const { labels } = parseLabels(next.labelsText);
  const before = was.labels ?? {};
  const out: Record<string, string | null> = {};
  for (const [k, v] of Object.entries(labels)) if (before[k] !== v) out[k] = v;
  for (const k of Object.keys(before)) if (!(k in labels)) out[k] = null;
  const renamed = next.name.trim() !== was.name;
  if (!renamed && !Object.keys(out).length) return null;
  return { ...(renamed ? { name: next.name.trim() } : {}), ...(Object.keys(out).length ? { labels: out } : {}) };
}

// ---- save as a template (POST /v1/vm-templates) ---------------------------------------------------------------------------------
export const templateNameProblem = (n: string): string => (/^[A-Za-z0-9][A-Za-z0-9._-]{0,62}$/.test(n.trim()) ? '' : "A template name is 1 to 63 characters: letters, digits, '.', '_' or '-', starting with a letter or digit.");
/** The machine's own creation request, without per-instance fields; the daemon strips what it must. */
export function templateBody(vm: { request?: unknown }, name: string, description: string, replace: boolean) {
  return { name: name.trim(), ...(description.trim() ? { description: description.trim() } : {}), spec: vm.request ?? {}, replace };
}
export const buildTemplateProblem = (name: string, ref: string): string => (templateNameProblem(name) || (ref.trim() ? '' : 'Enter an OCI image reference such as alpine:3.22.'));

// ---- resources ---------------------------------------------------------------------------------------------------------------------
export function hotplugCpuProblem(add: string, current: number): string {
  if (!whole(add) || asNum(add) < 1) return 'Add a whole number of vCPUs, at least 1.';
  if (asNum(add) > 255) return 'At most 255 vCPUs can be added in one step.';
  if (current + asNum(add) > 255) return `${current} + ${add} is more than 255 vCPUs.`;
  return '';
}
export const hotplugMemProblem = (add: string): string => (!whole(add) || asNum(add) < 1 ? 'Add a whole number of MiB, at least 1.' : '');
export function balloonProblem(mib: string, configured: number): string {
  if (!whole(mib)) return 'Enter the MiB to take from the guest (0 returns it all).';
  if (asNum(mib) >= configured) return `That is all of the machine's ${configured} MiB: leave some for the guest.`;
  return '';
}

export interface LimitsDraft { cpu: string; mem: string; io: string; pids: string; cpuset: string }
export const EMPTY_LIMITS: LimitsDraft = { cpu: '', mem: '', io: '', pids: '', cpuset: '' };
/** "0-3,6" becomes [0,1,2,3,6]; null when it is not a CPU list. */
export function parseCpuList(s: string): number[] | null {
  const out = new Set<number>();
  for (const part of s.split(',').map((p) => p.trim()).filter(Boolean)) {
    const m = part.match(/^(\d+)(?:-(\d+))?$/);
    if (!m) return null;
    const a = Number(m[1]);
    const b = m[2] === undefined ? a : Number(m[2]);
    if (b < a || b - a > 4096) return null;
    for (let i = a; i <= b; i++) out.add(i);
  }
  return out.size ? [...out].sort((x, y) => x - y) : null;
}
export function limitsProblem(d: LimitsDraft): string {
  if (!Object.values(d).some((v) => v.trim())) return 'Fill in at least one limit.';
  if (d.cpu.trim() && (!whole(d.cpu) || asNum(d.cpu) < 1)) return 'CPU quota is a percentage of one core: 100 is one core, 200 is two.';
  if (d.mem.trim() && (!whole(d.mem) || asNum(d.mem) < 1)) return 'Memory limit is a whole number of MiB.';
  if (d.io.trim() && (!whole(d.io) || asNum(d.io) < 1 || asNum(d.io) > 10000)) return 'I/O weight is from 1 to 10000 (the default is 100).';
  if (d.pids.trim() && (!whole(d.pids) || asNum(d.pids) < 1)) return 'Process limit is a whole number, at least 1.';
  if (d.cpuset.trim() && !parseCpuList(d.cpuset)) return 'CPU pinning is a list like 0-3,6.';
  return '';
}
/** `POST /v1/vms/{id}/resources`: only the fields that were filled in; the memory limit is sent in bytes. */
export function limitsBody(d: LimitsDraft) {
  return {
    ...(d.cpu.trim() ? { cpu_quota_percent: asNum(d.cpu) } : {}),
    ...(d.mem.trim() ? { memory_max_bytes: asNum(d.mem) * 1048576 } : {}),
    ...(d.io.trim() ? { io_weight: asNum(d.io) } : {}),
    ...(d.pids.trim() ? { pids_max: asNum(d.pids) } : {}),
    ...(d.cpuset.trim() ? { cpuset_cpus: parseCpuList(d.cpuset) } : {}),
  };
}

export interface ThrottleDraft { iops: string; bps: string; iopsMax: string; bpsMax: string; burst: string }
export const EMPTY_THROTTLE: ThrottleDraft = { iops: '', bps: '', iopsMax: '', bpsMax: '', burst: '' };
export function throttleProblem(d: ThrottleDraft): string {
  for (const [label, v] of [['IOPS', d.iops], ['Throughput', d.bps], ['Burst IOPS', d.iopsMax], ['Burst throughput', d.bpsMax], ['Burst seconds', d.burst]] as const) if (v.trim() && (!whole(v) || asNum(v) < 1)) return `${label} is a whole number, at least 1.`;
  if ((d.iopsMax.trim() || d.bpsMax.trim()) && !d.burst.trim()) return 'A burst allowance needs the number of burst seconds.';
  return '';
}
/** `PUT .../throttle`: an empty draft clears the limit (`throttle: null`). Throughput is entered in MiB/s and sent in bytes per second. */
export function throttleBody(d: ThrottleDraft) {
  const t = {
    ...(d.iops.trim() ? { iops_total: asNum(d.iops) } : {}), ...(d.bps.trim() ? { bps_total: asNum(d.bps) * 1048576 } : {}),
    ...(d.iopsMax.trim() ? { iops_total_max: asNum(d.iopsMax) } : {}), ...(d.bpsMax.trim() ? { bps_total_max: asNum(d.bpsMax) * 1048576 } : {}),
    ...(d.burst.trim() ? { burst_seconds: asNum(d.burst) } : {}),
  };
  return { throttle: Object.keys(t).length ? t : null };
}

// ---- network devices -------------------------------------------------------------------------------------------------------------
export interface Forward { host_port: number; guest_port: number; protocol: string; host_addr?: string | null; guests?: boolean }
export interface ForwardDraft { host: string; guest: string; protocol: 'tcp' | 'udp'; localOnly: boolean }
export function forwardsProblem(rows: ForwardDraft[]): string {
  const seen = new Set<string>();
  for (const r of rows) {
    if (!whole(r.host) || !whole(r.guest) || asNum(r.host) < 1 || asNum(r.host) > 65535 || asNum(r.guest) < 1 || asNum(r.guest) > 65535) return 'Ports are whole numbers from 1 to 65535.';
    const k = `${r.protocol}/${asNum(r.host)}/${r.localOnly}`;
    if (seen.has(k)) return `Host port ${r.host} is forwarded twice.`;
    seen.add(k);
  }
  return '';
}
export const forwardsBody = (rows: ForwardDraft[]) => ({ forwards: rows.map((r) => ({ host_port: asNum(r.host), guest_port: asNum(r.guest), protocol: r.protocol, ...(r.localOnly ? { host_addr: '127.0.0.1' } : {}) })) });
export const draftsOf = (f: Forward[]): ForwardDraft[] => f.map((x) => ({ host: String(x.host_port), guest: String(x.guest_port), protocol: x.protocol === 'udp' ? 'udp' : 'tcp', localOnly: x.host_addr === '127.0.0.1' }));

export const macProblem = (s: string): string => (!s.trim() || /^([0-9a-f]{2}:){5}[0-9a-f]{2}$/i.test(s.trim()) ? '' : 'A MAC address looks like 52:54:00:12:34:56.');
export const bridgeProblem = (s: string): string => (/^[A-Za-z0-9_.:-]{1,15}$/.test(s.trim()) ? '' : 'Name a host bridge, for example br0 (at most 15 characters).');
export const absPathProblem = (p: string): string => (!p.trim().startsWith('/') ? 'Use an absolute path on the host.' : p.split('/').includes('..') ? "The path must not contain '..'." : '');

// ---- snapshots, backups, branches ---------------------------------------------------------------------------------------------------
export const restoreBackupBody = (name: string) => ({ name });
export const exportBranchBody = (path: string) => ({ path: path.trim() });
export const importBranchBody = (path: string, name: string) => ({ path: path.trim(), ...(name.trim() ? { name: name.trim() } : {}) });

// ---- CBT (changed-block-tracking backups to object storage) ----------------------------------------------------------------------------
export type CbtTargetKind = 'dir' | 's3';
export interface CbtTargetDraft { kind: CbtTargetKind; path: string; endpoint: string; bucket: string; region: string; accessKey: string; secretKey: string; pathStyle: boolean }
export const EMPTY_TARGET: CbtTargetDraft = { kind: 'dir', path: '', endpoint: '', bucket: '', region: 'us-east-1', accessKey: '', secretKey: '', pathStyle: true };
export function targetProblem(t: CbtTargetDraft): string {
  if (t.kind === 'dir') return t.path.trim().startsWith('/') ? '' : 'Enter the absolute path of the backup directory on this host.';
  if (!/^https?:\/\/\S+$/.test(t.endpoint.trim())) return 'The endpoint is a URL such as https://s3.eu-central-1.amazonaws.com or http://minio:9000.';
  if (!t.bucket.trim()) return 'Enter the bucket name.';
  if (!t.accessKey.trim() || !t.secretKey.trim()) return 'Enter the access key id and the secret access key.';
  return '';
}
/** What is sent to the daemon as `target`. The secret key lives only in this object for the length of the request. */
export const targetBody = (t: CbtTargetDraft) => (t.kind === 'dir' ? { type: 'dir', path: t.path.trim() } : { type: 's3', endpoint: t.endpoint.trim(), bucket: t.bucket.trim(), region: t.region.trim() || 'us-east-1', accessKeyId: t.accessKey.trim(), secretAccessKey: t.secretKey, pathStyle: t.pathStyle });
/** The part of the target that is safe to remember in this browser: never the secret key. */
export const rememberableTarget = (t: CbtTargetDraft): Omit<CbtTargetDraft, 'secretKey'> => { const { secretKey: _drop, ...rest } = t; return rest; };

/** A 32-byte key is 44 base64 characters. */
export function encryptionKeyProblem(id: string, key: string): string {
  if (!id.trim() && !key.trim()) return '';
  if (!id.trim()) return 'Name the key (any label you will recognise).';
  try { return atob(key.trim()).length === 32 ? '' : 'The key must be 32 bytes, base64 encoded (44 characters).'; } catch { return 'The key must be 32 bytes, base64 encoded (44 characters).'; }
}
export const encryptionBody = (id: string, key: string) => (id.trim() && key.trim() ? { keyId: id.trim(), key: key.trim() } : null);

export interface CbtDraft { target: CbtTargetDraft; prefix: string; mode: 'full' | 'incremental'; parentKey: string; parentSeq: string; parentId: string; chainId: string; sequence: string; quiesce: 'auto' | 'required' | 'never'; keyId: string; key: string }
export const newId = (p: string, now = new Date()): string => `${p}-${now.toISOString().replace(/[-:T]/g, '').slice(0, 14)}`;
export function cbtBackupProblem(d: CbtDraft): string {
  const t = targetProblem(d.target);
  if (t) return t;
  if (!/^[A-Za-z0-9][A-Za-z0-9._/-]{0,200}$/.test(d.prefix.trim())) return 'Key prefix names where this machine\'s backups live, such as shop/web-01.';
  if (!d.chainId.trim()) return 'A chain needs an id.';
  if (!whole(d.sequence)) return 'The sequence is a whole number: 0 for the first backup of a chain.';
  if (d.mode === 'incremental' && (!d.parentKey.trim() || !d.parentId.trim() || !whole(d.parentSeq))) return 'An incremental needs its parent: the previous backup\'s id, sequence and manifest key.';
  return encryptionKeyProblem(d.keyId, d.key);
}
export function cbtBackupBody(d: CbtDraft, backupId: string) {
  return {
    target: targetBody(d.target), prefix: d.prefix.trim(), chainId: d.chainId.trim(), sequence: asNum(d.sequence), backupId, mode: d.mode,
    ...(d.mode === 'incremental' ? { parent: { backupId: d.parentId.trim(), sequence: asNum(d.parentSeq), manifestKey: d.parentKey.trim() } } : {}),
    quiesce: d.quiesce, ...(encryptionBody(d.keyId, d.key) ? { encryption: encryptionBody(d.keyId, d.key) } : {}),
  };
}
export function cbtRestoreProblem(t: CbtTargetDraft, manifestKey: string, keyId: string, key: string): string {
  return targetProblem(t) || (manifestKey.trim() ? '' : 'Enter the manifest key of the backup to restore (it ends in manifest.json).') || encryptionKeyProblem(keyId, key);
}
export const cbtRestoreBody = (t: CbtTargetDraft, manifestKey: string, keyId: string, key: string) => ({ target: targetBody(t), manifestKey: manifestKey.trim(), ...(encryptionBody(keyId, key) ? { encryption: encryptionBody(keyId, key) } : {}) });
export function cbtSynthProblem(t: CbtTargetDraft, prefix: string, manifestKey: string, backupId: string, keyId: string, key: string): string {
  return targetProblem(t) || (prefix.trim() ? '' : 'Enter the key prefix of the chain.') || (manifestKey.trim() ? '' : 'Enter the manifest key of the chain point to consolidate.') || (backupId.trim() ? '' : 'Name the new synthetic full backup.') || encryptionKeyProblem(keyId, key);
}
export const cbtSynthBody = (t: CbtTargetDraft, prefix: string, manifestKey: string, backupId: string, keyId: string, key: string) => ({ target: targetBody(t), prefix: prefix.trim(), manifestKey: manifestKey.trim(), backupId: backupId.trim(), ...(encryptionBody(keyId, key) ? { encryption: encryptionBody(keyId, key) } : {}) });
export const cbtDeleteKeys = (text: string): string[] => text.split('\n').map((l) => l.trim()).filter(Boolean);
export const cbtDeleteProblem = (t: CbtTargetDraft, text: string): string => {
  const keys = cbtDeleteKeys(text);
  const bad = keys.find((k) => !k.endsWith('manifest.json'));
  return targetProblem(t) || (keys.length ? '' : 'List at least one manifest key, one per line.') || (bad ? `${bad.slice(0, 50)} is not a manifest key (it ends in manifest.json).` : '');
};
export const cbtDeleteBody = (t: CbtTargetDraft, text: string) => ({ target: targetBody(t), manifestKeys: cbtDeleteKeys(text) });

export interface CbtJobLike { id: string; kind: string; state: string; phase: string; bytesDone: number; bytesTotal: number; error?: string | null; fullRequired?: boolean; manifestKey?: string | null; skipped?: { name: string; reason: string }[] }
export const cbtPct = (j: Pick<CbtJobLike, 'bytesDone' | 'bytesTotal'>): number => (j.bytesTotal > 0 ? Math.min(100, (j.bytesDone / j.bytesTotal) * 100) : 0);
export const cbtDone = (j: Pick<CbtJobLike, 'state'>): boolean => j.state === 'succeeded' || j.state === 'failed';
export const cbtTone = (state: string): 'ok' | 'bad' | 'info' => (state === 'succeeded' ? 'ok' : state === 'failed' ? 'bad' : 'info');

/** The browser's own log of finished backups per machine (manifest keys are not secret; the daemon has no list route for them). */
export interface ChainEntry { at: string; job: string; kind: string; manifest_key: string; backup_id?: string; chain_id?: string; sequence?: number }
export const chainKey = (vmId: string): string => `fluxvm-cbt-log:${vmId}`;
export function appendChain(log: ChainEntry[], e: ChainEntry, max = 50): ChainEntry[] {
  return log.some((x) => x.job === e.job) ? log : [e, ...log].slice(0, max);
}

// ---- guest tools -------------------------------------------------------------------------------------------------------------------------
export interface QgaExecDraft { path: string; args: string; powershell: string; timeout: string }
export function qgaExecProblem(d: QgaExecDraft): string {
  if (!d.path.trim() && !d.powershell.trim()) return 'Enter a program path, or PowerShell text.';
  if (d.timeout.trim() && (!whole(d.timeout) || asNum(d.timeout) < 1 || asNum(d.timeout) > 3600)) return 'The timeout is from 1 to 3600 seconds.';
  return '';
}
/** One argument per line, so quoting never matters. */
export const qgaExecBody = (d: QgaExecDraft) => ({ ...(d.powershell.trim() ? { powershell: d.powershell } : { path: d.path.trim(), args: d.args.split('\n').filter((l) => l !== '') }), ...(d.timeout.trim() ? { timeout_seconds: asNum(d.timeout) } : {}) });
export function firewallProblem(name: string, port: string): string {
  if (!name.trim()) return 'Name the rule so it can be closed later.';
  if (!whole(port) || asNum(port) < 1 || asNum(port) > 65535) return 'The port is from 1 to 65535.';
  return '';
}
export const firewallOpenBody = (name: string, port: string, protocol: 'tcp' | 'udp') => ({ name: name.trim(), port: asNum(port), protocol });
export const guestUserProblem = (u: string): string => (/^[A-Za-z_][A-Za-z0-9_.@-]{0,63}$/.test(u.trim()) ? '' : 'Enter the guest user name.');
export function passwordProblem(user: string, pw: string, again: string): string {
  const u = guestUserProblem(user);
  if (u) return u;
  if (!pw) return 'Enter a password.';
  if (pw !== again) return 'The two passwords differ.';
  return '';
}
export const passwordBody = (user: string, pw: string, crypted: boolean) => ({ username: user.trim(), password: pw, crypted });
export const timeSyncBody = (mode: 'host' | 'rtc') => ({ mode });
export const fsStatusText = (s: unknown): string => (s === 'frozen' ? 'Frozen: guest writes are held until it is thawed.' : s === 'thawed' ? 'Thawed: the guest writes normally.' : `Unknown (${String(s ?? 'no answer')})`);

// ---- security and access ---------------------------------------------------------------------------------------------------------------------
export type SigninMode = 'password' | 'username' | 'username_tab';
export const SIGNIN_MODES: { value: SigninMode; label: string; help: string }[] = [
  { value: 'password', label: 'Password only', help: 'A macOS login window or lock screen with the user already chosen.' },
  { value: 'username', label: 'Username, Enter, password', help: 'A text console or a greeter that asks one field at a time.' },
  { value: 'username_tab', label: 'Username, Tab, password', help: 'A form with both fields.' },
];
export const signinBody = (mode: SigninMode, submit: boolean) => ({ mode, submit });
export const setSigninBody = (username: string, password: string) => ({ ...(username.trim() ? { username: username.trim() } : {}), password });
export const signinPasswordProblem = (pw: string): string => (pw ? '' : 'Enter the password to store.');

export interface UsernetDraft { allowCidrs: string; denyCidrs: string; allowPorts: string; denyPorts: string; dnsAllow: string; dnsDeny: string; allowPrivate: 'keep' | 'yes' | 'no' }
export const EMPTY_USERNET: UsernetDraft = { allowCidrs: '', denyCidrs: '', allowPorts: '', denyPorts: '', dnsAllow: '', dnsDeny: '', allowPrivate: 'keep' };
const list = (s: string): string[] => s.split(/[\s,]+/).map((x) => x.trim()).filter(Boolean);
const cidr = (s: string): boolean => /^[0-9a-f:.]+\/\d{1,3}$/i.test(s) || /^[0-9a-f:.]+$/i.test(s);
export function usernetProblem(d: UsernetDraft): string {
  if (!Object.entries(d).some(([k, v]) => (k === 'allowPrivate' ? v !== 'keep' : String(v).trim()))) return 'Fill in at least one rule to change.';
  for (const c of [...list(d.allowCidrs), ...list(d.denyCidrs)]) if (!cidr(c)) return `${c} is not an address or CIDR such as 10.0.0.0/8.`;
  for (const p of [...list(d.allowPorts), ...list(d.denyPorts)]) if (!whole(p) || asNum(p) < 1 || asNum(p) > 65535) return `${p} is not a port from 1 to 65535.`;
  return '';
}
/** `PUT /v1/vms/{id}/usernet/policy` is a patch: only the lists that were filled in replace the current ones. */
export function usernetBody(d: UsernetDraft) {
  const v4 = (s: string) => list(s).filter((c) => !c.includes(':'));
  const v6 = (s: string) => list(s).filter((c) => c.includes(':'));
  return {
    ...(d.allowCidrs.trim() ? { allow_cidrs: v4(d.allowCidrs), ...(v6(d.allowCidrs).length ? { allow_cidrs6: v6(d.allowCidrs) } : {}) } : {}),
    ...(d.denyCidrs.trim() ? { deny_cidrs: v4(d.denyCidrs), ...(v6(d.denyCidrs).length ? { deny_cidrs6: v6(d.denyCidrs) } : {}) } : {}),
    ...(d.allowPorts.trim() ? { allow_ports: list(d.allowPorts).map(Number) } : {}), ...(d.denyPorts.trim() ? { deny_ports: list(d.denyPorts).map(Number) } : {}),
    ...(d.dnsAllow.trim() ? { dns_allow: list(d.dnsAllow) } : {}), ...(d.dnsDeny.trim() ? { dns_deny: list(d.dnsDeny) } : {}),
    ...(d.allowPrivate !== 'keep' ? { allow_private: d.allowPrivate === 'yes' } : {}),
  };
}

/** A USB accessory the Mac offers its guests: the runner answers `registry_id` as a string and an optional `description`; the attach call takes the id as a number. */
export interface UsbPhysical { registry_id: string; description?: string }
export const usbLabel = (u: UsbPhysical): string => u.description || `device ${u.registry_id}`;

/** Evidence the daemon holds for the machine: what it measured at boot. Secrets are never in it. */
export const evidenceRows = (ev: Record<string, unknown> | null | undefined): [string, string][] => {
  if (!ev) return [];
  const rows: [string, string][] = [];
  const add = (k: string, label: string, f: (v: unknown) => string = (v) => String(v)) => { if (ev[k] !== undefined && ev[k] !== null) rows.push([label, f(ev[k])]); };
  add('class', 'Evidence class'); add('profile', 'Security profile', (v) => (typeof v === 'string' ? v : JSON.stringify(v)));
  add('hardware_attestation', 'Hardware attestation', (v) => (v ? 'yes' : 'no')); add('secure_boot', 'Secure boot', (v) => (v ? 'on' : 'off')); add('vtpm_attached', 'Virtual TPM', (v) => (v ? 'attached' : 'none'));
  add('catalog_signed', 'Image from a signed catalog', (v) => (v ? 'yes' : 'no')); add('image_sha256', 'Image sha256'); add('kernel_sha256', 'Kernel sha256'); add('firmware_sha256', 'Firmware sha256');
  return rows;
};

// ---- diagnostics and migration -----------------------------------------------------------------------------------------------------------------
export interface DiagDraft { pcapSeconds: string; pcapFilter: string; memoryDump: boolean; redact: boolean; logLines: string }
export const EMPTY_DIAG: DiagDraft = { pcapSeconds: '0', pcapFilter: '', memoryDump: false, redact: true, logLines: '2000' };
export function diagProblem(d: DiagDraft): string {
  if (!whole(d.pcapSeconds) || asNum(d.pcapSeconds) > 30) return 'Packet capture is 0 to 30 seconds (0 skips it).';
  if (d.pcapFilter.trim() && asNum(d.pcapSeconds) === 0) return 'A capture filter needs a capture time.';
  if (!whole(d.logLines) || asNum(d.logLines) < 1 || asNum(d.logLines) > 20000) return 'Log lines is from 1 to 20000.';
  return '';
}
export const diagBody = (d: DiagDraft) => ({ pcap_seconds: asNum(d.pcapSeconds), pcap_filter: d.pcapFilter.trim(), memory_dump: d.memoryDump, redact: d.redact, log_lines: asNum(d.logLines) });
export interface DiagJob { token: string; state: string; created_at: string; finished_at?: string | null; error?: string | null; size_bytes?: number; sha256?: string; sections?: { name: string; ok: boolean; error?: string | null; bytes: number }[]; request?: { memory_dump?: boolean; redact?: boolean; pcap_seconds?: number } }
export const diagTone = (s: string): 'ok' | 'bad' | 'info' => (s === 'done' ? 'ok' : s === 'failed' ? 'bad' : 'info');
/** The same bundle from a terminal. */
export const diagWhere = (id: string): string => `fluxctl incident ${id} --output bundle.tar.gz`;

export interface TuneDraft { bandwidth: string; downtime: string; throttleInit: string; throttleInc: string; throttleMax: string }
export const EMPTY_TUNE: TuneDraft = { bandwidth: '', downtime: '', throttleInit: '', throttleInc: '', throttleMax: '' };
export function tuneProblem(d: TuneDraft): string {
  if (!Object.values(d).some((v) => v.trim())) return 'Fill in at least one setting.';
  for (const [l, v, max] of [['Bandwidth', d.bandwidth, Infinity], ['Max downtime', d.downtime, Infinity], ['Initial throttle', d.throttleInit, 99], ['Throttle step', d.throttleInc, 99], ['Max throttle', d.throttleMax, 99]] as const) if (v.trim() && (!whole(v) || asNum(v) < 1 || asNum(v) > max)) return `${l} is a whole number from 1${Number.isFinite(max) ? ` to ${max}` : ''}.`;
  return '';
}
export const tuneBody = (d: TuneDraft) => ({
  ...(d.bandwidth.trim() ? { bandwidth_mbps: asNum(d.bandwidth) } : {}), ...(d.downtime.trim() ? { max_downtime_ms: asNum(d.downtime) } : {}),
  ...(d.throttleInit.trim() ? { cpu_throttle_initial_pct: asNum(d.throttleInit) } : {}), ...(d.throttleInc.trim() ? { cpu_throttle_increment_pct: asNum(d.throttleInc) } : {}), ...(d.throttleMax.trim() ? { max_cpu_throttle_pct: asNum(d.throttleMax) } : {}),
});

export interface VmOpLike { id: string; op: string; tag: string; state: string; started_at: string; finished_at?: string | null; error?: string | null }
export const OP_LABEL: Record<string, string> = { snapshot: 'Checkpoint', restore: 'Restore', 'start-from-snapshot': 'Start from checkpoint', 'restore-backup': 'Restore from backup' };
export const opTone = (s: string): 'ok' | 'bad' | 'info' => (s === 'succeeded' ? 'ok' : s === 'failed' ? 'bad' : 'info');
export const opActive = (ops: VmOpLike[]): boolean => ops.some((o) => o.state === 'running');

/** Memory report: what the host really gives the machine, in words. */
export interface MemReport { configured_mib: number; usage?: { rss_kib: number; pss_kib: number; private_kib: number; shared_kib: number; swap_kib: number } | null; balloon?: { memory_mib: number; target_mib: number; actual_mib: number } | null; guest?: { total_mib?: number | null; free_mib?: number | null; available_mib?: number | null } | null }
export const kib = (n: number): string => (n >= 1048576 ? `${(n / 1048576).toFixed(1)} GiB` : `${Math.round(n / 1024)} MiB`);
