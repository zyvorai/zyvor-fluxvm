// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//
// The fleet Studio against a real central, in a headless browser: sign in as the operator and as a tenant, open every page of the
// nav through its menus at desktop width and again at phone width, open a host's drain sheet and a VM's sheet, and sign out.
// Fails on any uncaught exception, console error, failed request or HTTP error status that signing in does not explain.
// ui/e2e/smoke.cjs covers more widths and both themes, but against a mock API, as the operator only and with the token injected.
// Driven by scripts/e2e/console-ui.sh, which starts central and two simulated Macs; usage: node console-ui.mjs URL ADMIN_TOKEN TENANT_TOKEN
import { createRequire } from 'node:module';
const require = createRequire(import.meta.url);
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const [url, adminTok, tenantTok] = process.argv.slice(2);
if (!tenantTok) { console.error('usage: console-ui.mjs URL ADMIN_TOKEN TENANT_TOKEN'); process.exit(2); }
let fails = 0;
const ok = (n) => console.log('ok   ' + n);
const bad = (n, why) => { console.log('FAIL ' + n + (why ? ' :: ' + why : '')); fails++; };
const check = (n, cond, why) => (cond ? ok(n) : bad(n, why));
const visible = (loc) => loc.waitFor({ state: 'visible', timeout: 8000 }).then(() => true, () => false);

const COMMON = ['/', '/hosts', '/vms', '/networks', '/volumes', '/pools', '/tunnels', '/billing', '/activity'];
const ROLES = [
  { label: 'operator', token: adminTok, pages: [...COMMON, '/images', '/pairing', '/enrollment', '/recipes', '/operations', '/tenants'], hosts: ['sim-mac', 'sim-mac2'] },
  { label: 'tenant', token: tenantTok, pages: [...COMMON, '/keys', '/members'] },
];

const browser = await chromium.launch({ ...(process.env.PW_CHROME ? { executablePath: process.env.PW_CHROME } : { channel: 'chrome' }), headless: true });

async function run({ label, token, pages, hosts }) {
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 }, reducedMotion: 'reduce' });
  const page = await ctx.newPage();
  page.setDefaultTimeout(8000);
  const problems = [];
  let signedIn = false;
  page.on('pageerror', (e) => problems.push('exception: ' + e.message));
  // Chrome's "Failed to load resource" repeats what the response handler below judges by route and status.
  page.on('console', (m) => m.type() === 'error' && !/^Failed to load resource/.test(m.text()) && problems.push('console: ' + m.text().slice(0, 200)));
  // Chrome also reports a fetch answered with 204 (sign-out) as aborted; it has been answered.
  const noContent = new WeakSet();
  page.on('requestfailed', (r) => !noContent.has(r) && problems.push(`request failed: ${r.url()} ${r.failure()?.errorText}`));
  page.on('response', (r) => {
    if (r.status() === 204) noContent.add(r.request());
    if (r.status() < 400) return;
    const path = new URL(r.url()).pathname;
    // Before sign-in the app probes without a token, or with the wrong one; central answers 400 to `/fleet/tenants/me`
    // for the operator, which is how the app tells the roles apart.
    if (r.status() === 401 && !signedIn) return;
    if (r.status() === 400 && path === '/fleet/tenants/me' && label === 'operator') return;
    problems.push(`HTTP ${r.status()} ${path}`);
  });

  const nav = page.getByRole('navigation', { name: 'Primary' });
  const form = page.getByRole('heading', { name: 'Sign in.' });
  const input = page.getByLabel('API token');
  const stored = () => page.evaluate(() => sessionStorage.getItem('fluxvm.token'));

  await page.goto(url + '/console/', { waitUntil: 'load' });
  check(label + ': the sign-in form shows first', (await visible(form)) && (await nav.count()) === 0);
  await input.fill('wrong-token');
  await page.getByRole('button', { name: 'Continue' }).click();
  check(label + ': a wrong token is refused with a message', await visible(page.getByRole('alert').filter({ hasText: 'That token was not accepted.' })));
  check(label + ': and is not kept, and the app stays closed', (await stored()) === null && (await nav.count()) === 0);
  await input.fill(token);
  signedIn = true;
  await input.press('Enter');
  check(label + ': the right token opens the app', await visible(nav));

  const links = await nav.locator('.fx-nav-links a').evaluateAll((as) => as.map((a) => a.getAttribute('href').slice(1)));
  check(label + ': the nav offers exactly the pages of this role', [...links].sort().join() === [...pages].sort().join(), links.join(' '));

  // What a page must satisfy once its data has arrived.
  const settle = async (to) => {
    await page.waitForFunction((t) => (location.hash.replace(/^#/, '') || '/') === t, to);
    await page.locator('main h1').first().waitFor();
    await page.waitForTimeout(700);
    return page.evaluate(() => ({
      h1: document.querySelectorAll('h1').length,
      text: document.querySelector('main').innerText.trim(),
      leak: (document.body.innerText.match(/.{0,20}(\bundefined\b|\[object Object\]|\bNaN\b).{0,20}/) || [''])[0],
      alerts: [...document.querySelectorAll('[role=alert]')].map((e) => e.textContent.trim()).filter(Boolean),
      overflow: document.documentElement.scrollWidth - window.innerWidth,
    }));
  };
  // Follow the link as a person does: open the menu it is in first, and move away so that it closes again.
  const follow = async (to) => {
    const link = nav.locator(`.fx-nav-links a[href="#${to}"]`);
    const group = nav.locator('.fx-nav-group', { has: page.locator(`a[href="#${to}"]`) });
    const inMenu = (await group.count()) > 0;
    if (inMenu) await group.hover();
    await link.click();
    await page.mouse.move(640, 880);
    if (inMenu) await link.waitFor({ state: 'hidden' });
    return settle(to);
  };

  for (const to of [...links.filter((l) => l !== '/'), '/']) {
    try {
      const r = await follow(to);
      check(`${label}: ${to} renders under one heading`, r.h1 === 1 && r.text.length > 0, `${r.h1} <h1>`);
      check(`${label}: ${to} shows no error and leaks no "undefined", "[object Object]" or NaN`, !r.leak && !r.alerts.length, r.leak || r.alerts.join(' | '));
    } catch (e) { bad(`${label}: ${to} opens from the nav`, e.message.split('\n')[0]); }
  }

  try {
    await follow('/activity');
    await page.getByRole('tab', { name: 'Alerts' }).click();
    check(label + ': the alerts (notifications) tab opens', (await page.getByRole('tab', { name: 'Alerts' }).getAttribute('aria-selected')) === 'true' && (await visible(page.locator('main .fx-card').first())));

    await follow('/hosts');
    if (hosts) {
      for (const h of hosts) check(`${label}: the host ${h} has its card`, await visible(page.locator('main .fx-card', { hasText: new RegExp(h + '(?![0-9])') }).first()));
      await page.getByRole('button', { name: 'Drain', exact: true }).first().click();
      const drain = page.getByRole('dialog', { name: /^Drain sim-mac/ });
      check(label + ': the drain sheet of a host opens', await visible(drain));
      await page.keyboard.press('Escape');
      await drain.waitFor({ state: 'hidden' });
    }

    await follow('/vms');
    await page.getByRole('row').filter({ hasText: 'web1' }).click();
    const sheet = page.getByRole('dialog', { name: 'web1' });
    check(label + ': the sheet of the VM opens with its console log', (await visible(sheet)) && (await visible(sheet.getByText('Console log'))));
    await page.waitForTimeout(700);
    await page.keyboard.press('Escape');
    await sheet.waitFor({ state: 'hidden' });

    const theme = () => page.evaluate(() => document.documentElement.getAttribute('data-theme'));
    const before = await theme();
    await page.getByRole('button', { name: /^Switch to (light|dark) theme$/ }).click();
    check(label + ': the theme button switches the theme', (await theme()) !== before);

    await page.setViewportSize({ width: 390, height: 800 });
    await page.getByRole('button', { name: 'Menu' }).click();
    check(label + ': the phone menu opens', (await page.getByRole('button', { name: 'Menu' }).getAttribute('aria-expanded')) === 'true');
    await page.keyboard.press('Escape');
    const wide = [];
    for (const to of links) {
      await page.evaluate((t) => { location.hash = '#' + t; }, to);
      const r = await settle(to);
      if (r.overflow > 1) wide.push(`${to} by ${r.overflow}px`);
    }
    check(label + ': no page scrolls sideways at phone width', !wide.length, wide.join(', '));

    await page.getByRole('button', { name: 'Sign out' }).click();
    signedIn = false;
    check(label + ': sign out returns to the form and forgets the token', (await visible(form)) && (await stored()) === null);
    await page.reload({ waitUntil: 'load' });
    check(label + ': and a reload stays signed out', (await visible(form)) && (await nav.count()) === 0);
  } catch (e) { bad(label + ': the run completes', e.message.split('\n').slice(0, 3).join(' ')); }

  const unique = [...new Set(problems)];
  check(label + ': no script errors, console errors, failed requests or unexpected HTTP errors', !unique.length, unique.slice(0, 6).join(' | '));
  await ctx.close();
}

for (const role of ROLES) await run(role);
await browser.close();
console.log('\n' + fails + ' check(s) failed');
process.exit(Math.min(fails, 125));
