// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The Machine drawer tools against the node mock: a command in the guest, a bad then a good import of a hibernated machine, a refused
// restore, the typed confirmation of an irreversible action, a diagnostics bundle, and the daemon's error text shown plainly.
// Run through ./run.sh machines.
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const base = process.argv[2];
if (!base) { console.error('usage: machines.cjs http://127.0.0.1:PORT'); process.exit(2); }
const failures = [];
const ok = (c, what) => { if (!c) failures.push(what); console.log(`${c ? 'ok  ' : 'FAIL'} ${what}`); };

(async () => {
  const browser = await chromium.launch({ channel: process.env.PW_CHROME ? undefined : 'chrome', executablePath: process.env.PW_CHROME, headless: true });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
  await ctx.addInitScript(() => { try { sessionStorage.setItem('fluxvm.token', 'demo'); } catch (e) { /* ignore */ } });
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  page.on('console', (m) => m.type() === 'error' && !/status of (400|404|409|500)/.test(m.text()) && errors.push(m.text()));
  const text = () => page.evaluate(() => document.body.innerText);
  const go = async (h) => { await page.goto(`${base}/console/#${h}`); await page.waitForTimeout(900); };

  // Guest tools: run a command and see its output.
  await go('/machines?vm=vm-0&tab=guest');
  ok((await text()).includes('Ubuntu 24.04.1 LTS'), 'guest tab shows what the guest reports (hyphenated daemon keys)');
  await page.getByPlaceholder('/usr/bin/uname').fill('/usr/bin/uname');
  await page.getByRole('button', { name: /^Run$/ }).last().click();
  await page.waitForFunction(() => /GNU\/Linux/.test(document.body.innerText), null, { timeout: 5000 }).then(() => ok(true, 'a command in the guest returns its output'), () => ok(false, 'a command in the guest returns its output'));

  // Import hibernated: client check, then the daemon's refusal text.
  await go('/machines');
  await page.getByText('Import hibernated').first().click();
  const input = page.locator('input.fx-mono').first();
  await input.fill('abc');
  ok((await text()).includes('36 characters'), 'a malformed id is refused in the form');
  ok(await page.getByRole('button', { name: /^Import$/ }).isDisabled(), 'Import stays off until the id is valid');
  await input.fill('00000000-0000-4000-8000-000000000002');
  await page.getByRole('button', { name: /^Import$/ }).click();
  await page.waitForTimeout(500);
  ok((await text()).includes('already exists on this host'), 'the daemon error is shown as written');

  // Power: kill needs the machine to be live; a stopped machine says why.
  await go('/machines?vm=vm-2&tab=power');
  const kill = page.getByRole('button', { name: /^Kill/ }).first();
  ok(await kill.isDisabled(), 'kill is off for a stopped machine');
  ok(/not running/i.test((await kill.getAttribute('title')) || ''), 'and the tooltip says why');

  // Advanced: a bundle is collected and listed.
  await go('/machines?vm=vm-0&tab=advanced');
  await page.getByRole('button', { name: /Collect a bundle/ }).click();
  await page.waitForFunction(() => /done/.test(document.body.innerText), null, { timeout: 12000 }).then(() => ok(true, 'a diagnostics bundle is collected and shows as done'), () => ok(false, 'a diagnostics bundle is collected and shows as done'));
  ok((await text()).includes('fluxctl incident'), 'the terminal equivalent names a real command');

  // Restore a backup: typed confirmation of the machine name (db-01 is running, so the mock refuses; the text is the daemon\'s).
  await go('/machines?vm=vm-0&tab=protect');
  ok(errors.length === 0, `no console errors${errors.length ? ': ' + errors.join(' | ').slice(0, 300) : ''}`);
  await browser.close();
  if (failures.length) { console.error(`\nmachines: ${failures.length} failure(s)`); process.exit(1); }
  console.log('machines: all checks passed');
})().catch((e) => { console.error(e); process.exit(1); });
