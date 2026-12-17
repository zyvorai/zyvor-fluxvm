// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Top-bar menu behaviour in a real browser: click toggles (mouse), keyboard open and arrows, Escape returns focus,
// outside press, navigation and focus leaving all close, hover opens for a mouse, the mobile burger works at 360px.
// Run through ./run.sh nav (mock node API). Set PW_CHROME to use a Chrome binary other than the installed one.
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const base = process.argv[2];
if (!base) { console.error('usage: nav.cjs http://127.0.0.1:PORT'); process.exit(2); }

const failures = [];
const ok = (cond, what) => { if (!cond) failures.push(what); console.log(`${cond ? 'ok  ' : 'FAIL'} ${what}`); };

(async () => {
  const browser = await chromium.launch({ channel: process.env.PW_CHROME ? undefined : 'chrome', executablePath: process.env.PW_CHROME, headless: true });
  const ctx = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  await ctx.addInitScript(() => { try { sessionStorage.setItem('fluxvm.token', 'demo'); } catch (e) { /* ignore */ } });
  const page = await ctx.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(String(e)));
  page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
  await page.goto(`${base}/console/#/`);
  const nav = page.getByRole('navigation', { name: 'Primary' });
  const btn = (n) => nav.getByRole('button', { name: n });
  const expanded = async (n) => (await btn(n).getAttribute('aria-expanded')) === 'true';
  await btn('Machines').waitFor();
  ok((await btn('Machines').getAttribute('aria-haspopup')) === 'menu', 'group buttons advertise aria-haspopup=menu');

  // click toggles
  await btn('Machines').click();
  ok(await expanded('Machines'), 'click opens Machines');
  await page.waitForTimeout(400);
  ok(await expanded('Machines'), 'Machines stays open (no hover/click flicker)');
  await btn('Machines').click();
  ok(!(await expanded('Machines')), 'second click closes');
  await page.mouse.move(5, 400);
  await page.waitForTimeout(300);

  // hover opens, leaving closes, and a click while hover-open keeps it open
  await btn('Platform').hover();
  await page.waitForTimeout(250);
  ok(await expanded('Platform'), 'hover opens Platform');
  await btn('Platform').click();
  await page.waitForTimeout(250);
  ok(await expanded('Platform'), 'click on a hover-opened menu keeps it open');
  await page.mouse.move(600, 600);
  await page.waitForTimeout(350);
  ok(await expanded('Platform'), 'a pinned menu ignores the pointer leaving');
  // outside press closes
  await page.mouse.click(600, 600);
  ok(!(await expanded('Platform')), 'press outside closes');

  // navigation closes: pick an item, the menu is gone on the next page
  await btn('Platform').click();
  await nav.getByRole('menuitem', { name: /Network/ }).first().click();
  await page.waitForTimeout(300);
  ok(page.url().endsWith('#/network'), 'menu item navigates');
  ok(!(await expanded('Platform')), 'menu is closed after navigating');
  ok(await nav.getByRole('menuitem', { name: /Network/ }).first().isHidden(), 'menu panel is hidden after navigating');
  // navigation by other means (hash change) closes too
  await btn('Machines').click();
  await page.evaluate(() => { location.hash = '#/events'; });
  await page.waitForTimeout(200);
  ok(!(await expanded('Machines')), 'hash navigation closes the menu');

  // keyboard
  await btn('Machines').focus();
  await page.keyboard.press('ArrowDown');
  await page.waitForTimeout(150);
  ok(await expanded('Machines'), 'ArrowDown opens');
  ok((await page.evaluate(() => document.activeElement?.getAttribute('role'))) === 'menuitem', 'focus moves to the first item');
  await page.keyboard.press('ArrowDown');
  const second = await page.evaluate(() => document.activeElement?.textContent || '');
  ok(/Branches/.test(second), 'ArrowDown moves to the next item');
  await page.keyboard.press('ArrowUp');
  await page.keyboard.press('End');
  ok(/Branches/.test(await page.evaluate(() => document.activeElement?.textContent || '')), 'End moves to the last item');
  await page.keyboard.press('Escape');
  ok(!(await expanded('Machines')), 'Escape closes');
  ok((await page.evaluate(() => document.activeElement?.id)) === 'nav-btn-machines', 'Escape returns focus to the button');
  await btn('Machines').focus();
  await page.keyboard.press('Enter');
  await page.waitForTimeout(150);
  ok(await expanded('Machines'), 'Enter opens');
  ok((await page.evaluate(() => document.activeElement?.getAttribute('role'))) === 'menuitem', 'Enter moves focus into the menu');
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  await page.keyboard.press('Tab');
  await page.waitForTimeout(100);
  ok(!(await expanded('Machines')), 'tabbing out of the menu closes it');
  await btn('Machines').focus();
  await page.keyboard.press('ArrowRight');
  ok((await page.evaluate(() => document.activeElement?.id)) === 'nav-btn-agents', 'ArrowRight moves along the bar (roving focus)');

  // 360px: burger
  await page.setViewportSize({ width: 360, height: 740 });
  await page.waitForTimeout(150);
  const burger = nav.getByRole('button', { name: 'Open menu' });
  await burger.click();
  ok(await nav.locator('.fx-nav-links.is-open').count() === 1, 'burger opens the mobile menu');
  await btn('Platform').click();
  ok(await nav.getByRole('menuitem', { name: /Network/ }).first().isVisible(), 'a group expands inside the mobile menu');
  await nav.getByRole('menuitem', { name: /Network/ }).first().click();
  await page.waitForTimeout(250);
  ok(await nav.locator('.fx-nav-links.is-open').count() === 0, 'mobile menu closes after navigating');
  ok(!(await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth)), 'no horizontal overflow at 360px');

  ok(errors.length === 0, `no console errors${errors.length ? ': ' + errors.join(' | ') : ''}`);
  await browser.close();
  if (failures.length) { console.error(`\n${failures.length} failure(s)`); process.exit(1); }
  console.log('\nnav: all checks passed');
})().catch((e) => { console.error(e); process.exit(1); });
