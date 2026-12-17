// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// The catalog pages in Chrome against the mock node API (mock-catalog.mjs): machine sizes and device defaults (create, validation,
// typed delete, read-only, empty, error), stack templates (read the file, confirm, result, refusal) and the image build flow, at
// 360/390/414/1280 px in both themes. Fails on console errors, page errors, failed requests that the case does not expect, horizontal
// overflow and a page without exactly one <h1>. SHOTS=dir also saves small PNGs at 360 px.
// Run through ./run.sh catalog, or: PW_CORE=... node catalog.cjs http://127.0.0.1:PORT [--widths 360,1280]
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const fs = require('fs');

const [, , base, ...rest] = process.argv;
if (!base) { console.error('usage: catalog.cjs http://127.0.0.1:PORT [--widths 360,390,414,1280]'); process.exit(2); }
const widths = (rest.includes('--widths') ? rest[rest.indexOf('--widths') + 1] : '360,390,414,1280').split(',').map(Number);
const shots = process.env.SHOTS;
if (shots) fs.mkdirSync(shots, { recursive: true });
const findings = [];
let steps = 0;

(async () => {
  const browser = await chromium.launch({ ...(process.env.PW_CHROME ? { executablePath: process.env.PW_CHROME } : { channel: 'chrome' }), headless: true });
  for (const theme of ['dark', 'light']) {
    for (const width of widths) {
      const ctx = await browser.newContext({ viewport: { width, height: 900 }, reducedMotion: 'reduce' });
      await ctx.addInitScript(([t]) => { sessionStorage.setItem('fluxvm.token', 'demo'); localStorage.setItem('fluxvm-theme', t); }, [theme]);
      const tag = `@${width}px ${theme}`;

      // One case = one fresh page. `expectHttp` lists the statuses the case provokes on purpose.
      const scene = async (name, path, fn, { setup, expectHttp = [] } = {}) => {
        const page = await ctx.newPage();
        const bad = (m) => findings.push(`${name} ${tag}: ${m}`);
        const ok = async (loc, what, timeout = 5000) => { steps++; try { await loc.first().waitFor({ state: 'visible', timeout }); } catch { bad(`missing: ${what}`); } };
        const absent = async (loc, what) => { steps++; try { await loc.first().waitFor({ state: 'detached', timeout: 4000 }); } catch { bad(`should not be there: ${what}`); } };
        page.on('console', (m) => { if (m.type() !== 'error') return; if (expectHttp.length && /status of (\d+)/.test(m.text())) return; bad('console ' + m.text().slice(0, 160)); });
        page.on('pageerror', (e) => bad('exception ' + String(e).slice(0, 160)));
        page.on('response', (r) => { if (r.status() >= 400 && !expectHttp.includes(r.status())) bad(`HTTP ${r.status()} ${new URL(r.url()).pathname}`); });
        if (setup) await setup(page);
        await page.goto(`${base}/console/#${path}`, { waitUntil: 'load' });
        await page.waitForSelector('main', { timeout: 8000 }).catch(() => bad('no <main>'));
        await fn(page, ok, absent, bad);
        const r = await page.evaluate(() => ({ overflow: document.documentElement.scrollWidth - innerWidth, h1: document.querySelectorAll('h1').length }));
        if (r.overflow > 1) bad(`horizontal overflow by ${r.overflow}px`);
        if (r.h1 !== 1) bad(`${r.h1} <h1> elements`);
        await page.close();
      };
      const shot = async (page, name) => { if (shots && width === 360) await page.screenshot({ path: `${shots}/${name}-${theme}.png` }); };
      const fill = (page, label, v) => page.getByLabel(label, { exact: false }).first().fill(v);

      await scene('sizes', '/instance-types', async (page, ok, absent) => {
        await ok(page.getByText('medium:1'), 'built-in size medium:1');
        await ok(page.getByText('built in').first(), 'built-in pill');
        await shot(page, 'sizes-list');
        await page.getByRole('button', { name: 'Delete small' }).waitFor();
        steps++; if (!(await page.getByRole('button', { name: 'Delete small' }).isDisabled())) findings.push(`sizes ${tag}: built-in delete is enabled`);
        await page.getByRole('button', { name: /New size/ }).click();
        await fill(page, 'Name', 'bad name');
        await fill(page, 'Memory (MiB)', '64');
        await page.getByRole('button', { name: 'Save size' }).click();
        await ok(page.getByText('Use letters, digits, dot, dash and underscore.'), 'name validation');
        await ok(page.getByText('At least 128 MiB.'), 'memory validation');
        await shot(page, 'sizes-form-errors');
        await fill(page, 'Name', 'tiny');
        await fill(page, 'Memory (MiB)', '512');
        await fill(page, 'vCPUs', '1');
        await page.getByRole('button', { name: 'Save size' }).click();
        await ok(page.getByTestId('size-row').filter({ hasText: 'tiny:1' }), 'the new size in the list');
        await page.getByRole('button', { name: 'Delete tiny' }).click();
        const del = page.getByRole('button', { name: 'Delete', exact: true });
        steps++; if (!(await del.isDisabled())) findings.push(`sizes ${tag}: delete enabled before the name is typed`);
        await shot(page, 'sizes-delete-confirm');
        await fill(page, 'Type tiny to confirm', 'tiny');
        await del.click();
        await absent(page.getByTestId('size-row').filter({ hasText: 'tiny:1' }), 'the deleted size');
        await page.getByRole('tab', { name: 'Device defaults' }).click();
        await ok(page.getByText('secure-windows'), 'the stored device defaults');
        await shot(page, 'defaults-list');
      });
      await scene('sizes-details', '/instance-types', async (page, ok) => {
        await ok(page.getByText('medium:1'), 'built-in size');
        await page.getByRole('button', { name: 'Details' }).first().click();
        await ok(page.getByRole('dialog').getByText(/"memory_mib"/), 'details JSON from the detail route');
      });
      await scene('sizes-readonly', '/instance-types', async (page, ok) => {
        await ok(page.getByText('medium:1'), 'list for a read-only sign-in');
        await ok(page.getByText(/This sign-in is read-only/).first(), 'the read-only explanation');
        steps++; if (!(await page.getByRole('button', { name: /New size/ }).isDisabled())) findings.push(`sizes-readonly ${tag}: New size enabled`);
        await shot(page, 'sizes-readonly');
      }, { expectHttp: [403], setup: (page) => page.route('**/v1/egress/check', (r) => r.fulfill({ status: 403, contentType: 'application/json', body: '{"error":"admin role required"}' })) });
      await scene('sizes-empty', '/instance-types', async (page, ok) => { await ok(page.getByText('No sizes yet'), 'empty state'); await shot(page, 'sizes-empty'); },
        { setup: (page) => page.route('**/v1/instancetypes', (r) => r.request().method() === 'GET' ? r.fulfill({ status: 200, contentType: 'application/json', body: '{"items":[]}' }) : r.continue()) });
      await scene('sizes-error', '/instance-types', async (page, ok) => { await ok(page.getByText('Could not read the machine sizes'), 'error state'); await ok(page.getByText(/catalog file is corrupt/), 'the cause'); await shot(page, 'sizes-error'); },
        { expectHttp: [500], setup: (page) => page.route('**/v1/instancetypes', (r) => r.fulfill({ status: 500, contentType: 'application/json', body: '{"error":"catalog file is corrupt"}' })) });

      await scene('templates', '/templates', async (page, ok) => {
        await ok(page.getByText('An in-memory store on port 6379.'), 'template card');
        await page.getByRole('button', { name: 'Read the file of Redis' }).click();
        await ok(page.getByText(/image: redis:7/), 'the template file from the detail route');
        await page.keyboard.press('Escape');
        await page.getByRole('button', { name: /^Start$/ }).first().click();
        await ok(page.getByText(/fluxctl templates run redis on the node/), 'what starting does');
        await shot(page, 'templates-confirm');
        await page.getByRole('dialog').getByRole('button', { name: 'Start', exact: true }).click();
        await ok(page.getByText('Redis started'), 'the result');
        await shot(page, 'templates-result');
      });
      await scene('templates-refused', '/templates', async (page, ok) => {
        await ok(page.getByText('A web server on the k3s cluster.'), 'k3s template');
        await page.getByRole('button', { name: /^Start$/ }).nth(1).click();
        await page.getByRole('dialog').getByRole('button', { name: 'Start', exact: true }).click();
        await ok(page.getByText(/needs a FluxVM k3s cluster and none is running/), 'the daemon text, plainly');
        await shot(page, 'templates-refused');
      }, { expectHttp: [422] });

      await scene('image-build', '/images', async (page, ok) => {
        await ok(page.getByText('ubuntu-24.04'), 'catalog row');
        await page.getByRole('button', { name: 'Build image' }).click();
        await page.getByRole('button', { name: 'Review' }).click();
        await ok(page.getByText(/Give the base image/), 'source validation');
        await shot(page, 'build-form-errors');
        await fill(page, 'Base image', 'https://example.test/base.img');
        await fill(page, 'Write to', '/var/lib/fluxvm/images/mine.qcow2');
        await page.getByLabel('Commands to run').fill('echo hello');
        await page.getByRole('button', { name: 'Review' }).click();
        await ok(page.getByText(/run 1 command as root inside the image/), 'review sentence');
        await shot(page, 'build-review');
        await page.getByRole('button', { name: 'Build image' }).last().click();
        await ok(page.getByText('Built.'), 'build result');
        await fill(page, 'Catalog name', 'mine');
        await page.getByRole('button', { name: 'Add to catalog' }).click();
        await ok(page.getByText('mine added to the catalog'), 'added to the catalog');
      });
      await ctx.close();
    }
  }
  await browser.close();
  const unique = [...new Set(findings)];
  for (const f of unique) console.error('  x ' + f);
  console.log(`catalog: ${steps} checks, ${unique.length} finding(s)`);
  process.exit(unique.length ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(3); });
