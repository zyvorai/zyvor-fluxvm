// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Drives the real sign-in page in Chrome against a running daemon that has password users, and saves screenshots of
// each state (username step, password step, error, lockout; light, dark, 320 px). It checks the behaviour as it goes
// (no layout shift when an error appears, focus moves to the password, signing in lands on the console).
// Usage: PW_CORE=.../playwright-core node login-shots.cjs http://127.0.0.1:PORT OUTDIR [CREDFILE]
// CREDFILE: first line is the password of the user named on its second line `user: NAME` (never printed).
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const fs = require('fs');

const [, , base, out, credFile] = process.argv;
if (!base || !out) {
  console.error('usage: login-shots.cjs http://127.0.0.1:PORT OUTDIR [CREDFILE]');
  process.exit(2);
}
fs.mkdirSync(out, { recursive: true });
let user = '', pass = '';
if (credFile) {
  const l = fs.readFileSync(credFile, 'utf8').split('\n');
  pass = l[0].trim();
  user = (l[1] || '').replace(/^user:\s*/, '').trim();
}
const fails = [];
const ok = (c, m) => { if (!c) { fails.push(m); console.error('FAIL', m); } else console.log('ok  ', m); };

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.PW_CHROME || undefined, channel: process.env.PW_CHROME ? undefined : 'chrome' });
  const errors = [];
  for (const [scheme, width, tag] of [['light', 1100, 'light'], ['dark', 1100, 'dark'], ['light', 320, 'light-320'], ['dark', 320, 'dark-320']]) {
    const ctx = await browser.newContext({ viewport: { width, height: width === 320 ? 640 : 760 }, colorScheme: scheme, deviceScaleFactor: 1 });
    const page = await ctx.newPage();
    page.on('pageerror', (e) => errors.push(String(e)));
    // A 401 (wrong password, signed-out probe) and a 429 (lockout) are the expected answers.
    page.on('console', (m) => { if (m.type() === 'error' && !/status of 4(01|29)/.test(m.text())) errors.push(m.text()); });
    const external = [];
    page.on('request', (r) => { const u = new URL(r.url()); if (u.origin !== new URL(base).origin && !r.url().startsWith('data:')) external.push(r.url()); });
    await page.goto(base + '/console/login.html');
    await page.waitForSelector('#username');
    await page.waitForTimeout(500);
    await page.screenshot({ path: `${out}/1-username-${tag}.png` });
    ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), `${tag}: no horizontal overflow`);

    // The "Need an account?" disclosure, opened (then closed again so the steps below are unchanged).
    await page.click('#help summary');
    await page.waitForTimeout(250);
    await page.screenshot({ path: `${out}/1b-help-open-${tag}.png` });
    ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), `${tag}: no horizontal overflow with the help open`);
    await page.click('#help summary');

    await page.fill('#username', `nobody-${tag}-${Date.now()}`);
    await page.keyboard.press('Enter');
    await page.waitForTimeout(500);
    ok(await page.evaluate(() => document.activeElement && document.activeElement.id === 'password'), `${tag}: focus moves to the password`);
    await page.fill('#password', 'not the password 123');
    await page.screenshot({ path: `${out}/2-password-${tag}.png` });

    const before = await page.evaluate(() => document.getElementById('card').getBoundingClientRect().height);
    await page.keyboard.press('Enter');
    await page.waitForSelector('#msg.show');
    await page.waitForTimeout(450);
    const after = await page.evaluate(() => document.getElementById('card').getBoundingClientRect().height);
    ok(Math.abs(before - after) < 1, `${tag}: an error does not change the card height (${before} -> ${after})`);
    ok((await page.textContent('#msg-text')) === 'Incorrect username or password', `${tag}: plain error text`);
    await page.screenshot({ path: `${out}/3-error-${tag}.png` });

    if (tag === 'light' || tag === 'dark-320') {
      const name = `lockdemo-${tag}`;
      await page.click('#back');
      await page.fill('#username', name);
      await page.keyboard.press('Enter');
      for (let i = 0; i < 6; i++) {
        await page.waitForTimeout(150);
        if ((await page.textContent('#msg-text')).startsWith('Too many')) break;
        await page.fill('#password', 'wrong wrong wrong ' + i);
        await page.keyboard.press('Enter');
        await page.waitForTimeout(500);
      }
      ok((await page.textContent('#msg-text')).startsWith('Too many attempts'), `${tag}: lockout message`);
      ok(/Try again in \d+:\d\d/.test(await page.textContent('#count')), `${tag}: countdown shown`);
      await page.waitForTimeout(400);
      await page.screenshot({ path: `${out}/4-lockout-${tag}.png` });
    }
    ok(external.length === 0, `${tag}: no requests outside the daemon (${external.join(',')})`);
    await ctx.close();
  }
  if (process.env.SETUP_URL) {
    for (const [scheme, width, tag] of [['light', 1100, 'light'], ['dark', 1100, 'dark'], ['light', 320, 'light-320']]) {
      const ctx = await browser.newContext({ viewport: { width, height: width === 320 ? 700 : 760 }, colorScheme: scheme });
      const page = await ctx.newPage();
      await page.goto(process.env.SETUP_URL + '/console/login.html');
      await page.waitForSelector('#setup:not([hidden])');
      await page.waitForTimeout(400);
      ok((await page.textContent('#title')) === 'Set up FluxVM Studio', `${tag}: setup panel replaces the form`);
      ok(await page.isHidden('#form'), `${tag}: no sign-in form in the setup state`);
      await page.screenshot({ path: `${out}/6-setup-${tag}.png` });
      await ctx.close();
    }
  }
  if (user && pass) {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await ctx.newPage();
    await page.goto(base + '/console/');
    await page.waitForURL(/login\.html/);
    ok(true, 'the console sends a signed-out visitor to the sign-in page');
    await page.fill('#username', user);
    await page.click('#next');
    await page.fill('#password', pass);
    await page.click('#submit');
    await page.waitForURL((u) => /\/console\/(#.*)?$/.test(u.pathname + u.hash) || u.pathname === '/console/', { timeout: 15000 });
    await page.waitForTimeout(1500);
    const cookies = await ctx.cookies();
    const c = cookies.find((k) => k.name.includes('fluxvm_session'));
    ok(!!c && c.httpOnly && c.sameSite === 'Strict', 'session cookie is HttpOnly and SameSite=Strict');
    ok(!(await page.evaluate(() => document.cookie)).includes('fluxvm_session'), 'script cannot read the cookie');
    await page.screenshot({ path: `${out}/5-signed-in.png` });
    ok(await page.locator('[aria-label="Sign out"]').count() > 0, 'the console shows after sign-in');
    await page.click('[aria-label="Sign out"]');
    await page.waitForURL(/login\.html/, { timeout: 10000 });
    ok(true, 'sign out returns to the sign-in page');
    await ctx.close();
  }
  await browser.close();
  ok(errors.length === 0, 'no console or page errors' + (errors.length ? ': ' + errors.slice(0, 3).join(' | ') : ''));
  process.exit(fails.length ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
