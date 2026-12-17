// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The in-app self-test in a real browser: opens Studio against the mock (or fixture) API, presses Run self-test, waits, and fails
// on any failed probe or console error. A second run answers /v1/cluster/health with a wrong shape and expects a FAIL that names
// the field. The write phase is not exercised here (it needs a daemon that creates machines); its guard is unit-tested.
// Run through ./run.sh selftest, or: PW_CORE=... node selftest.cjs http://127.0.0.1:PORT
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const base = process.argv[2];
if (!base) { console.error('usage: selftest.cjs http://127.0.0.1:PORT'); process.exit(2); }
const failures = [];
const ok = (c, what) => { if (!c) failures.push(what); console.log(`${c ? 'ok  ' : 'FAIL'} ${what}`); };

(async () => {
  const browser = await chromium.launch({ channel: process.env.PW_CHROME ? undefined : 'chrome', executablePath: process.env.PW_CHROME, headless: true });
  const run = async (name, setup, check) => {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 } });
    await ctx.addInitScript(() => { try { sessionStorage.setItem('fluxvm.token', 'demo'); } catch (e) { /* ignore */ } });
    const page = await ctx.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
    if (setup) await setup(page);
    await page.goto(`${base}/console/#/studio-test`);
    await page.getByTestId('run-selftest').click();
    await page.waitForFunction(() => /\d+ pass/.test(document.querySelector('[data-testid=selftest-summary]')?.textContent || '') && !document.querySelector('[aria-busy=true]'), null, { timeout: 60000 });
    const rows = await page.$$eval('tr[data-status]', (r) => r.map((x) => ({ s: x.getAttribute('data-status'), t: x.textContent || '' })));
    await check(rows, errors, page);
    await ctx.close();
  };
  await run('clean', null, (rows, errs) => {
    let errors = errs;
    const bad = rows.filter((r) => r.s === 'fail');
    ok(rows.length > 15, `self-test produced ${rows.length} results`);
    ok(bad.length === 0, `no failed probes${bad.length ? ': ' + bad.map((b) => b.t.slice(0, 120)).join(' | ') : ''}`);
    // Chrome logs every 404 as a console error; the optional probes (older-daemon routes) legitimately meet some, and are WARN rows.
    errors = errors.filter((e) => !/status of 404/.test(e));
    ok(errors.length === 0, `no console errors${errors.length ? ': ' + errors.join(' | ').slice(0, 300) : ''}`);
  });
  await run('wrong shape', (page) => page.route('**/v1/cluster/health', (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ headline: 7, light: 'ok', items: [], machines: [] }) })), (rows) => {
    const f = rows.find((r) => r.s === 'fail' && r.t.includes('/v1/cluster/health'));
    ok(!!f && f.t.includes('headline'), 'a wrong-shaped reply FAILS and names the field `headline`');
  });
  await browser.close();
  if (failures.length) { console.error(`\nselftest: ${failures.length} failure(s)`); process.exit(1); }
  console.log('selftest: all checks passed');
})().catch((e) => { console.error(e); process.exit(1); });
