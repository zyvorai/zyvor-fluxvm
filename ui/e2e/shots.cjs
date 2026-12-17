// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Screenshots of Studio for a design review: node shots.cjs http://127.0.0.1:PORT OUT_DIR [prefix] [--quick]
// Point it at the fixture server (ui/dev/fixture/server.mjs) or a real daemon. It also logs console errors and a rough
// text-contrast audit (WCAG AA 4.5:1 for text under 24px) per theme, so a regression is visible without opening the images.
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const fs = require('node:fs');
const [, , base, out, prefix = 'shot', ...flags] = process.argv;
if (!base || !out) { console.error('usage: shots.cjs BASE OUT_DIR [prefix] [--quick]'); process.exit(2); }
fs.mkdirSync(out, { recursive: true });
const quick = flags.includes('--quick');

const contrastAudit = () => {
  const parse = (c) => { const m = c.match(/rgba?\(([^)]+)\)/); if (!m) return null; const [r, g, b, a = 1] = m[1].split(/[ ,/]+/).filter(Boolean).map(Number); return { r, g, b, a }; };
  const lum = ({ r, g, b }) => { const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4; }; return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b); };
  const bgOf = (el) => { let layers = []; for (let e = el; e; e = e.parentElement) { const c = parse(getComputedStyle(e).backgroundColor); if (c && c.a > 0) { layers.push(c); if (c.a >= 0.99) break; } } let base = { r: 0, g: 0, b: 0 }; const root = getComputedStyle(document.documentElement).colorScheme.includes('dark'); base = root ? { r: 0, g: 0, b: 0 } : { r: 255, g: 255, b: 255 }; for (const l of layers.reverse()) base = { r: l.r * l.a + base.r * (1 - l.a), g: l.g * l.a + base.g * (1 - l.a), b: l.b * l.a + base.b * (1 - l.a) }; return base; };
  const bad = new Map();
  for (const el of document.querySelectorAll('main *, nav *')) {
    if (![...el.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim())) continue;
    const cs = getComputedStyle(el); if (cs.visibility === 'hidden' || cs.display === 'none' || +cs.opacity === 0) continue;
    const r = el.getBoundingClientRect(); if (!r.width || !r.height) continue;
    const fg = parse(cs.color); if (!fg) continue; const bg = bgOf(el);
    const f = { r: fg.r * fg.a + bg.r * (1 - fg.a), g: fg.g * fg.a + bg.g * (1 - fg.a), b: fg.b * fg.a + bg.b * (1 - fg.a) };
    const L1 = lum(f), L2 = lum(bg); const ratio = (Math.max(L1, L2) + 0.05) / (Math.min(L1, L2) + 0.05);
    const size = parseFloat(cs.fontSize), bold = +cs.fontWeight >= 700; const need = size >= 24 || (size >= 18.66 && bold) ? 3 : 4.5;
    if (ratio < need) { const k = `${(el.className && el.className.baseVal === undefined ? el.className : el.tagName).toString().slice(0, 40)} | ${el.textContent.trim().slice(0, 28)}`; if (!bad.has(k)) bad.set(k, ratio.toFixed(2)); }
  }
  return [...bad].slice(0, 14);
};

(async () => {
  const browser = await chromium.launch({ ...(process.env.PW_CHROME ? { executablePath: process.env.PW_CHROME } : { channel: 'chrome' }), headless: true });
  const errors = [];
  const audits = [];
  const shoot = async (page, name) => { await page.waitForTimeout(350); await page.screenshot({ path: `${out}/${prefix}-${name}.png`, scale: 'css' }); console.log('shot', name); };

  for (const theme of quick ? ['dark'] : ['dark', 'light']) {
    const ctx = await browser.newContext({ viewport: { width: 1360, height: 860 }, deviceScaleFactor: 1, colorScheme: theme });
    await ctx.addInitScript((t) => { try { sessionStorage.setItem('fluxvm.token', 'demo'); localStorage.setItem('fluxvm-theme', t); } catch (e) { /* ignore */ } }, theme);
    const page = await ctx.newPage();
    page.on('pageerror', (e) => errors.push(`[${theme}] pageerror ${e}`));
    page.on('console', (m) => m.type() === 'error' && errors.push(`[${theme}] console ${m.text()}`));
    page.on('requestfailed', (r) => errors.push(`[${theme}] failed ${r.url()}`));
    const go = async (hash, wait = 600) => { await page.goto(`${base}/console/#${hash}`); await page.waitForTimeout(wait); };

    await go('/', 14000);
    await shoot(page, `${theme}-home`);
    audits.push([`${theme} home`, await page.evaluate(contrastAudit)]);
    await page.mouse.move(400, 330); await page.waitForTimeout(100);
    await page.evaluate(() => window.scrollTo(0, 700)); await shoot(page, `${theme}-home-scrolled`); await page.evaluate(() => window.scrollTo(0, 0));

    await page.evaluate(() => localStorage.setItem('fluxvm-machines-view', 'table'));
    await go('/machines', 1500);
    await shoot(page, `${theme}-machines-table`);
    audits.push([`${theme} machines`, await page.evaluate(contrastAudit)]);
    await page.evaluate(() => localStorage.setItem('fluxvm-machines-view', 'grid'));
    await go('/machines', 1500);
    await page.reload(); await page.waitForTimeout(1500);
    await shoot(page, `${theme}-machines-grid`);

    await go('/machines?vm=fx-0001', 1500);
    await shoot(page, `${theme}-drawer-overview`);
    await page.getByRole('tab', { name: 'Metrics' }).click(); await page.waitForTimeout(500);
    await page.mouse.move(900, 330);
    await shoot(page, `${theme}-drawer-metrics`);
    await page.getByRole('tab', { name: 'Network' }).click(); await page.waitForTimeout(900);
    await shoot(page, `${theme}-drawer-network`);
    audits.push([`${theme} drawer`, await page.evaluate(contrastAudit)]);

    await go('/network', 1500);
    await shoot(page, `${theme}-network`);

    await go('/', 800);
    await page.getByRole('navigation', { name: 'Primary' }).getByRole('button', { name: 'Platform' }).click(); await page.waitForTimeout(500);
    await shoot(page, `${theme}-nav-platform-open`);
    await page.keyboard.press('Escape');
    await page.keyboard.press('Shift+/'); await page.waitForTimeout(400);
    await shoot(page, `${theme}-shortcuts`);
    await page.keyboard.press('Escape');
    await page.keyboard.press('Control+k'); await page.waitForTimeout(500); await page.keyboard.type('>'); await page.waitForTimeout(500);
    await shoot(page, `${theme}-palette`);
    await ctx.close();

    const m = await browser.newContext({ viewport: { width: 360, height: 760 }, deviceScaleFactor: 2, colorScheme: theme, hasTouch: true, isMobile: true });
    await m.addInitScript((t) => { try { sessionStorage.setItem('fluxvm.token', 'demo'); localStorage.setItem('fluxvm-theme', t); localStorage.setItem('fluxvm-machines-view', 'grid'); } catch (e) { /* ignore */ } }, theme);
    const mp = await m.newPage();
    mp.on('pageerror', (e) => errors.push(`[${theme} 360] pageerror ${e}`));
    mp.on('console', (x) => x.type() === 'error' && errors.push(`[${theme} 360] console ${x.text()}`));
    await mp.goto(`${base}/console/#/`); await mp.waitForTimeout(8000);
    await mp.screenshot({ path: `${out}/${prefix}-${theme}-360-home.png`, fullPage: false });
    console.log('shot', `${theme}-360-home`);
    const over = await mp.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    if (over > 0) errors.push(`[${theme} 360] horizontal overflow ${over}px on home`);
    await mp.goto(`${base}/console/#/machines`); await mp.waitForTimeout(1800);
    await mp.screenshot({ path: `${out}/${prefix}-${theme}-360-machines.png` });
    const over2 = await mp.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    if (over2 > 0) errors.push(`[${theme} 360] horizontal overflow ${over2}px on machines`);
    await mp.getByRole('button', { name: 'Open menu' }).tap(); await mp.waitForTimeout(400);
    await mp.screenshot({ path: `${out}/${prefix}-${theme}-360-nav.png` });
    await mp.getByRole('button', { name: 'Close menu' }).tap();
    await mp.goto(`${base}/console/#/machines?vm=fx-0001`); await mp.waitForTimeout(1500);
    await mp.screenshot({ path: `${out}/${prefix}-${theme}-360-drawer.png` });
    const over3 = await mp.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    if (over3 > 0) errors.push(`[${theme} 360] horizontal overflow ${over3}px in drawer`);
    await m.close();
  }
  await browser.close();
  for (const [where, list] of audits) console.log(`contrast <AA at ${where}: ${list.length ? list.map(([k, r]) => `${k} (${r})`).join('; ') : 'none found'}`);
  console.log(errors.length ? `PROBLEMS:\n${[...new Set(errors)].join('\n')}` : 'no console errors, failed requests or 360px overflow');
  process.exit(errors.length ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
