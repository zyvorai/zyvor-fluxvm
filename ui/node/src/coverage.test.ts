// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
// @ts-nocheck (reads files with node:fs; the UI tsconfig has no node types)

// Fails when a daemon route is in neither the wired set (the UI source calls it) nor a coverage rule, or when
// docs/studio-coverage.md is stale. Reads the router code, so a new `.route(...)` must be wired or explained.
import fs from 'node:fs';
import { describe, expect, it } from 'vitest';
// @ts-expect-error plain ESM script shared with the docs generator
import { extractRoutes, loadRules, markdown, status } from '../../dev/routes.mjs';

const routes = extractRoutes();
describe('studio coverage', () => {
  it('finds the router', () => expect(routes.node.length).toBeGreaterThan(300));
  it('classifies every route', () => {
    const rules = loadRules();
    const missing = routes.node.filter((r: { method: string; path: string }) => !status(r, rules)).map((r: { method: string; path: string }) => `${r.method} ${r.path}`);
    expect(missing).toEqual([]);
  });
  it('keeps docs/studio-coverage.md current (run: node ui/dev/routes.mjs --write)', () => {
    expect(fs.readFileSync(new URL('../../../docs/studio-coverage.md', import.meta.url), 'utf8')).toBe(markdown(routes));
  });
});
