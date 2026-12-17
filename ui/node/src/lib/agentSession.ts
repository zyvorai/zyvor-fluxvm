// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Pure helpers for the agent session pages (workbench, history, access) and the sandbox tools: validation that mirrors the
// daemon's own rules (so the form says what is wrong before a round trip), and the words the pages use for what came back.

export const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

/** The `approval_id` in the daemon's 428 text ("... (approval_id <uuid>): approve it with ..."). */
export function approvalIdFrom(message: string): string | null {
  const m = /approval_id ([0-9a-f-]{36})/i.exec(message);
  return m && UUID_RE.test(m[1]) ? m[1] : null;
}

export const fmtBytes = (n: number | null | undefined): string => {
  if (n == null || !Number.isFinite(n)) return '—';
  if (n < 1024) return `${n} B`;
  const u = ['KiB', 'MiB', 'GiB', 'TiB'];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < u.length - 1) (v /= 1024), i++;
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${u[i]}`;
};

export const joinPath = (dir: string, name: string): string => (dir === '/' ? '' : dir.replace(/\/+$/, '')) + '/' + name;
export const parentPath = (p: string): string => p.replace(/\/+$/, '').replace(/\/[^/]+$/, '') || '/';

/** The daemon's file path rule: absolute, at most 4096 characters, no `..`, newline or NUL. */
export function pathProblem(p: string): string {
  if (!p.startsWith('/')) return 'The path must start with /.';
  if (p.length > 4096) return 'The path is longer than 4096 characters.';
  if (/[\0\n]/.test(p)) return 'The path may not contain a newline.';
  if (p.split('/').includes('..')) return 'The path may not contain "..".';
  return '';
}
/** A path that names a file, not a directory. */
export const filePathProblem = (p: string): string => pathProblem(p) || (p.endsWith('/') ? 'The path must name a file, not a directory.' : '');
/** Deleting `/`, `/etc` or any single-component path is refused by the daemon. */
export const topLevelPath = (p: string): boolean => (p.replace(/\/+$/, '').match(/\//g) ?? []).length < 2;

/** Git's branch names, as the daemon accepts them (no option look-alikes). */
export function branchProblem(b: string): string {
  if (!b) return 'Give the branch a name.';
  if (b.length > 200 || /^[-/.]/.test(b) || /[/.]$/.test(b) || b.includes('..') || b.includes('//') || b.includes('@{') || b.endsWith('.lock') || !/^[A-Za-z0-9\-_./]+$/.test(b)) return 'Use letters, digits and - _ . / only; no leading - / . and no "..".';
  return '';
}

export function portProblem(s: string, min = 1): string {
  const n = Number(s);
  return Number.isInteger(n) && n >= min && n <= 65535 ? '' : `Use a port from ${min} to 65535.`;
}
export function secondsProblem(s: string, max: number): string {
  const n = Number(s);
  return Number.isInteger(n) && n >= 1 && n <= max ? '' : `Use 1 to ${max.toLocaleString()} seconds.`;
}
export const isHex64 = (s: string): boolean => /^[0-9a-f]{64}$/i.test(s);

/** Part of a secret URL or token that is safe to show after the one time it was displayed. */
export const maskSecret = (t: string): string => (t.length <= 12 ? '••••' : `${t.slice(0, 6)}…${t.slice(-4)}`);

/** What a token may do, in the daemon's words, with what each lets a holder do. */
export const TOKEN_OPS: { op: string; what: string }[] = [
  { op: 'read', what: 'See the session, its activity, artifacts and previews' },
  { op: 'exec', what: 'Run commands' },
  { op: 'jobs', what: 'Start and watch background jobs' },
  { op: 'files.read', what: 'Read files and uploads' },
  { op: 'files.write', what: 'Write, upload and delete files' },
  { op: 'git', what: 'Use git, including commit and branch' },
  { op: 'checkpoint', what: 'Take and restore checkpoints' },
  { op: 'preview', what: 'Open and close preview URLs' },
  { op: 'screen', what: 'See and drive the screen (macOS sessions)' },
];
export const TOKEN_DEFAULT_OPS = ['read', 'exec', 'files.read'];

export interface GitEntry { index: string; worktree: string; path: string; from?: string }
/** One short word per git status pair (`??`, ` M`, `A `, ...). */
export function gitWord(e: GitEntry): string {
  const c = e.index === '?' ? '?' : e.index !== ' ' ? e.index : e.worktree;
  const staged = e.index !== ' ' && e.index !== '?';
  const word = ({ '?': 'untracked', M: 'modified', A: 'added', D: 'deleted', R: 'renamed', C: 'copied', U: 'conflict' } as Record<string, string>)[c] ?? c;
  return staged && e.worktree !== ' ' && e.worktree !== '?' ? `${word}, then changed again` : staged ? `${word} (staged)` : word;
}
export const gitTone = (e: GitEntry): 'ok' | 'warn' | 'bad' | 'info' => (e.index === 'U' || e.worktree === 'U' ? 'bad' : e.index === '?' ? 'warn' : e.index !== ' ' ? 'ok' : 'info');

/** Lines of a unified diff, each with its kind, for colouring. */
export function diffLines(diff: string): { kind: 'add' | 'del' | 'hunk' | 'meta' | 'ctx'; text: string }[] {
  return diff.split('\n').map((text) => ({ kind: text.startsWith('+++') || text.startsWith('---') || text.startsWith('diff ') || text.startsWith('index ') ? 'meta' : text.startsWith('@@') ? 'hunk' : text.startsWith('+') ? 'add' : text.startsWith('-') ? 'del' : 'ctx', text }));
}

/** Chunks to send for a file: offsets and lengths. `from` resumes at what the daemon already has. */
export function chunkPlan(size: number, chunk: number, from = 0): { offset: number; length: number }[] {
  const out: { offset: number; length: number }[] = [];
  for (let o = from; o < size; o += chunk) out.push({ offset: o, length: Math.min(chunk, size - o) });
  return out;
}
export const UPLOAD_CHUNK = 4 * 1024 * 1024;
export const UPLOAD_MAX = 2 * 1024 * 1024 * 1024;

export async function sha256Hex(buf: ArrayBuffer): Promise<string> {
  const d = await crypto.subtle.digest('SHA-256', buf);
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, '0')).join('');
}

/** An absolute URL for a daemon-relative path such as `/preview/<token>/`. */
export const absoluteUrl = (origin: string, base: string, path: string): string => origin + base + path;

/** Shell-safe single quoting. */
export const shq = (s: string): string => (/^[\w./:@=,+-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);

export interface SshTarget { user?: string; host?: string | null; identity_file?: string; vsock_socket?: string | null; ssh_options?: string[] | string; note?: string }
/** The ssh command line for a target; over vsock it goes through the proxy named in the daemon's note. */
export function sshCommand(t: SshTarget): string {
  const opts = Array.isArray(t.ssh_options) ? t.ssh_options : typeof t.ssh_options === 'string' ? [t.ssh_options] : [];
  const o = opts.map((x) => shq(x)).join(' ');
  const id = t.identity_file ? `-i ${shq(t.identity_file)}` : '';
  if (t.vsock_socket) return ['ssh', id, `-o ProxyCommand=${shq(`fluxctl vsock-proxy ${t.vsock_socket} 22`)}`, o, `${t.user ?? 'user'}@guest`].filter(Boolean).join(' ');
  return ['ssh', id, o, `${t.user ?? 'user'}@${t.host ?? ''}`].filter(Boolean).join(' ');
}

// ---- rewind -------------------------------------------------------------------------------------------------------
export interface RewindPoint { tag: string; memory: boolean; created_at: string; trigger: string; command?: string; pinned?: boolean; screenshot?: boolean }
export interface RewindState { enabled: boolean; max_points: number; memory: boolean; triggers: string[]; points: RewindPoint[]; memory_available?: boolean }
export const REWIND_TRIGGERS: { id: string; label: string }[] = [
  { id: 'exec', label: 'Before each command' },
  { id: 'job', label: 'Before each background job' },
  { id: 'file', label: 'Before file writes and deletes' },
  { id: 'git', label: 'Before git commits and branches' },
];
/** Going back `n` steps from the newest point lands on this index (n=1 is the newest). */
export const undoTarget = (points: RewindPoint[], steps: number): number => points.length - steps;
/** Points an undo to `idx` drops (everything newer, except nothing is kept pinned across: the daemon truncates). */
export const droppedBy = (points: RewindPoint[], idx: number): number => Math.max(0, points.length - idx - 1);
export function pointTitle(p: RewindPoint): string {
  return p.command ? `Before: ${p.command}` : `${p.trigger} point`;
}

// ---- trajectory ---------------------------------------------------------------------------------------------------
export interface Step { seq: number; ts: string; source: 'ledger' | 'vm' | string; kind: string; detail?: unknown }
export function filterSteps(steps: Step[], source: string, text: string): Step[] {
  const t = text.trim().toLowerCase();
  return steps.filter((s) => (source === 'all' || s.source === source) && (!t || s.kind.toLowerCase().includes(t) || JSON.stringify(s.detail ?? '').toLowerCase().includes(t)));
}
export const stepTone = (s: Step): 'bad' | 'warn' | 'ok' | 'info' => (/refused|denied|failed|error/.test(s.kind) ? 'bad' : /approval|revoke|delete|undo|restore/.test(s.kind) ? 'warn' : s.source === 'vm' ? 'info' : 'ok');
export const detailText = (d: unknown, max = 160): string => {
  const t = typeof d === 'string' ? d : JSON.stringify(d ?? {});
  return t.length > max ? t.slice(0, max - 1) + '…' : t;
};

// ---- promote and replay -------------------------------------------------------------------------------------------
export interface PromotionPlan { apply: { path: string; kind: string }[]; already_applied: string[]; conflicts: { path: string; reason: string }[]; untouched: number }
export function planWords(p: PromotionPlan): string {
  const parts = [`${p.apply.length} to apply`];
  if (p.conflicts.length) parts.push(`${p.conflicts.length} in conflict`);
  if (p.already_applied.length) parts.push(`${p.already_applied.length} already there`);
  return parts.join(', ');
}
export interface ReplayStep { step: number; command: string; status: string; exit_code?: number | null; recorded_exit_code?: number | null; same_exit_code?: boolean; reason?: string }
export const replayTone = (s: ReplayStep): 'ok' | 'warn' | 'bad' => (s.status === 'ok' ? (s.same_exit_code === false ? 'warn' : 'ok') : 'bad');

// ---- sandboxes ----------------------------------------------------------------------------------------------------
export interface ChangeSet { added?: string[]; modified?: string[]; deleted?: string[]; unchanged?: number }
export const changeTotal = (c?: ChangeSet): number => (c?.added?.length ?? 0) + (c?.modified?.length ?? 0) + (c?.deleted?.length ?? 0);
export function changeWords(c?: ChangeSet): string {
  if (!c || changeTotal(c) === 0) return 'no changes';
  return [c.added?.length ? `${c.added.length} added` : '', c.modified?.length ? `${c.modified.length} changed` : '', c.deleted?.length ? `${c.deleted.length} deleted` : ''].filter(Boolean).join(', ');
}
/** Comma or newline separated paths for a baseline or a changes query. */
export const splitPaths = (s: string): string[] => s.split(/[\n,]/).map((x) => x.trim()).filter(Boolean);
export function warmProblem(s: string, max = 64): string {
  const n = Number(s);
  return Number.isInteger(n) && n >= 1 && n <= max ? '' : `Use a whole number from 1 to ${max}.`;
}

export function utf8Text(b64: string): string | null {
  try {
    const s = atob(b64);
    const bytes = new Uint8Array(s.length);
    for (let i = 0; i < s.length; i++) bytes[i] = s.charCodeAt(i);
    return new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    return null;
  }
}
export function toB64Utf8(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let s = '';
  for (let i = 0; i < bytes.length; i += 0x8000) s += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(s);
}
