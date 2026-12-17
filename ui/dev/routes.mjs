// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Lists every REST route the node daemon registers, read from the router code (crates/fluxvm-api/src, `.route(...)` calls),
// and classifies each one for docs/studio-coverage.md with the rules in ui/dev/coverage-rules.json.
//   node ui/dev/routes.mjs            print the table to stdout
//   node ui/dev/routes.mjs --write    rewrite docs/studio-coverage.md
// The Docker-engine compatibility routes (docker_engine*, a separate socket API for `docker` clients) are listed apart.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../../', import.meta.url));
export const SRC = path.join(root, 'crates/fluxvm-api/src');
const METHODS = ['get', 'post', 'put', 'patch', 'delete'];

/** The text between the parentheses opened at `i` (balanced, string-aware), and the index after the closing one. */
function balanced(s, i) {
  let depth = 0, q = '';
  for (let j = i; j < s.length; j++) {
    const c = s[j];
    if (q) { if (c === '\\') j++; else if (c === q) q = ''; continue; }
    if (c === '"') { q = c; continue; }
    if (c === '/' && s[j + 1] === '/') { while (j < s.length && s[j] !== '\n') j++; continue; }
    if (c === '(') depth++;
    else if (c === ')' && --depth === 0) return [s.slice(i + 1, j), j + 1];
  }
  return [s.slice(i + 1), s.length];
}

export function extractFile(file) {
  const src = fs.readFileSync(file, 'utf8');
  // Skip the unit-test modules: they register routes of their own.
  const cut = src.search(/\n#\[cfg\(test\)\]/);
  const code = cut >= 0 ? src.slice(0, cut) : src;
  const out = [];
  for (const m of code.matchAll(/\.route\(/g)) {
    const [args] = balanced(code, m.index + 6);
    const p = args.match(/^\s*"([^"]+)"/);
    if (!p) continue;
    const rest = args.slice(args.indexOf(',', p[0].length) + 1);
    const seen = new Set();
    for (const h of rest.matchAll(/(?:^|[^\w])(get|post|put|patch|delete)\s*\(\s*(?:[\w:]*::)?(\w+)?/g)) {
      const method = h[1].toUpperCase();
      if (!seen.has(method)) { seen.add(method); out.push({ method, path: p[1], handler: h[2] || '(closure)', file: path.basename(file) }); }
    }
  }
  return out;
}

export function extractRoutes(dir = SRC) {
  const files = fs.readdirSync(dir).filter((f) => f.endsWith('.rs'));
  const node = [], docker = [];
  for (const f of files) {
    const rows = extractFile(path.join(dir, f));
    (f.startsWith('docker_engine') ? docker : node).push(...rows);
  }
  const uniq = (rows) => [...new Map(rows.map((r) => [`${r.method} ${r.path}`, r])).values()].sort((a, b) => (a.path === b.path ? METHODS.indexOf(a.method.toLowerCase()) - METHODS.indexOf(b.method.toLowerCase()) : a.path < b.path ? -1 : 1));
  return { node: uniq(node), docker: uniq(docker) };
}

export const rulesPath = fileURLToPath(new URL('./coverage-rules.json', import.meta.url));
export const loadRules = () => JSON.parse(fs.readFileSync(rulesPath, 'utf8')).rules;

/** First rule whose `match` (a regex on `METHOD /path`) matches. */
export function classify(route, rules = loadRules()) {
  const key = `${route.method} ${route.path}`;
  return rules.find((r) => new RegExp(r.match).test(key)) ?? null;
}

// ---- which routes the UI source calls ------------------------------------------------------------------------------------
const UI_DIRS = ['ui/node/src', 'ui/core/src'];
function walk(d, out = []) {
  for (const e of fs.readdirSync(d, { withFileTypes: true })) {
    const f = path.join(d, e.name);
    if (e.isDirectory()) walk(f, out);
    else if (/\.(ts|tsx)$/.test(e.name) && !/\.test\.tsx?$/.test(e.name)) out.push(f);
  }
  return out;
}
/** Every `/v1/...` path the UI source builds, with the HTTP method of the `api.X(` call it sits in (GET when it is not in one). */
export function uiRefs() {
  const refs = [];
  for (const d of UI_DIRS) {
    for (const f of walk(path.join(root, d))) {
      const src = fs.readFileSync(f, 'utf8');
      const rel = path.relative(root, f).replace(/^ui\//, '');
      for (const m of src.matchAll(/(["'`])(\/(?:v1|mcp|metrics|healthz|readyz)[^"'`\n]*)\1/g)) {
        const before = src.slice(Math.max(0, m.index - 90), m.index);
        const call = before.match(/api\.(get|post|put|patch|del)\b(?:[^`'"\n]|<[^>]*>)*$/);
        const lit = m[2].split('?')[0].replace(/\$\{[^}]*\}/g, '{}').replace(/\$\{.*$/, '').replace(/\/$/, '');
        const fm = src.slice(m.index, m.index + m[0].length + 90).match(/method:\s*['"](GET|POST|PUT|PATCH|DELETE)['"]/);
        const fileCalls = /\b(api\.(get|post|put|patch|del)|fetch|usePoll|openStream|apiBase)\s*[(<]/.test(src);
        const head = m[2].split('${')[0];
        const pure = /^[\/\w.\-?=&:%]+$/.test(head);
        // A call site (api.X / fetch right before the literal), or a bare path constant/builder (a file that makes calls, or a node/src/lib path builder).
        const viaCall = !!call || (pure && (fileCalls || rel.startsWith('node/src/lib/')) && /(?:[=:,(\[]|return)\s*`?\s*$/.test(before)) || /fetch\(\s*[^)]*$/.test(before) || /apiBase\(\)\}?`?\s*\+?\s*$/.test(before) || /\bapiBase\(\)\}$/.test(before);
        refs.push({ called: viaCall, method: call ? (call[1] === 'del' ? 'DELETE' : call[1].toUpperCase()) : fm ? fm[1] : 'GET', path: lit, file: rel });
      }
    }
  }
  return refs;
}
const seg = (p) => p.split('/').filter(Boolean);
/** A UI path matches a route when each segment is equal, or the UI has a placeholder where the route has a parameter. */
export function refMatches(ref, route) {
  if (ref.method !== route.method) return false;
  const a = seg(ref.path), b = seg(route.path);
  if (a.length !== b.length) return false;
  return a.every((x, i) => x === b[i] || (/^\{.*\}$/.test(b[i]) && (x === '{}' || /^\{.*\}$/.test(x))));
}
export function wiredBy(route, refs = uiRefs()) {
  return [...new Set(refs.filter((r) => r.called && refMatches(r, route)).map((r) => r.file))];
}

export const roleOf = (r) => (r.method === 'GET' ? 'read-only' : 'admin');

/** Wired (the UI source calls it, or a rule lists it as built dynamically), else the first matching rule, else none. */
export function status(r, rules = loadRules(), refs = uiRefs()) {
  const files = wiredBy(r, refs);
  if (files.length) return { status: 'wired', where: files.slice(0, 3).map((f) => '`' + f.replace(/^node\/src\//, '') + '`').join(', ') + (files.length > 3 ? ` +${files.length - 3}` : '') };
  return classify(r, rules);
}

export function markdown(routes, rules = loadRules()) {
  const refs = uiRefs();
  const rows = routes.node.map((r) => ({ r, c: status(r, rules, refs) }));
  const count = (s) => rows.filter((x) => x.c?.status === s).length;
  const lines = [
    '# Studio coverage of the daemon REST API',
    '',
    '<!-- Generated by `node ui/dev/routes.mjs --write` from the router code and ui/dev/coverage-rules.json. Edit the rules, not this file. -->',
    '',
    'Every route the node daemon registers (read from `crates/fluxvm-api/src`), with whether Studio uses it. The test',
    '`ui/node/src/coverage.test.ts` fails when a route has no rule, when this file is stale, or when a rule matches nothing, so a new',
    'route must be wired or explained here.',
    '',
    `**${rows.length} routes**: ${count('wired')} wired in Studio, ${count('cli-only')} CLI-only (reason given), ${count('not-in-ui')} intentionally not in the UI (reason given), ${count('not-yet-wired')} not yet wired.`,
    '',
    'Minimum role: `read-only` for every `GET`, `admin` for any change (see docs/api.md, Authentication). Studio hides or disables actions the signed-in role cannot do.',
    '',
    '| Method | Path | Role | Status | Studio page and component, or the reason |',
    '|---|---|---|---|---|',
  ];
  for (const { r, c } of rows) lines.push(`| ${r.method} | \`${r.path}\` | ${roleOf(r)} | ${c ? c.status : 'UNCLASSIFIED'} | ${c ? (c.where ?? c.reason) : ''} |`);
  lines.push('', `## Docker engine compatibility routes (${routes.docker.length})`, '', 'Served on the separate Docker-compatible socket for `docker` clients, not the REST API Studio talks to. Studio shows the engine through `/v1/docker/*` (Docker page); these routes are not called by the UI.', '');
  return lines.join('\n') + '\n';
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const md = markdown(extractRoutes());
  if (process.argv.includes('--write')) fs.writeFileSync(path.join(root, 'docs/studio-coverage.md'), md);
  else process.stdout.write(md);
}
