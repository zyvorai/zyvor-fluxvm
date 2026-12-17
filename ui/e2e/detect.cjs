// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// "Detected on this host" and "Host details" in a real browser against the node mock (which serves the real Rust-written shapes):
// Linux and Mac, light and dark, at 360/390/414/1280 px, on the Kubernetes, Docker, Home and Host pages. Fails on console errors, page
// errors, horizontal overflow and missing text. Shots (360 px, light and dark) go to SHOTS_DIR if set.
// Run through ./run.sh detect.
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const fs = require('node:fs');

const [, , base] = process.argv;
if (!base) { console.error('usage: detect.cjs http://127.0.0.1:PORT'); process.exit(2); }
const SHOTS = process.env.SHOTS_DIR;
if (SHOTS) fs.mkdirSync(SHOTS, { recursive: true });
const WIDTHS = [360, 390, 414, 1280];

const set = (body) => fetch(`${base}/v1/__mock/detect`, { method: 'POST', headers: { authorization: 'Bearer demo' }, body: JSON.stringify(body) });

// platform, variant, kubeNone, page, what must be visible, what must not
const CASES = [
  { p: 'linux', v: 'detected', kubeNone: true, path: '/kubernetes', see: ['FluxVM manages no Kubernetes cluster', 'A Kubeza (k3s) cluster is running on this host. FluxVM did not create it, so it is shown read-only. Use fluxctl kube up to create one that FluxVM manages.'], not: [/\/etc\/rancher/] },
  { p: 'linux', v: 'detected', kubeNone: false, path: '/kubernetes', see: ['Detected on this host', 'Kubeza (k3s)'] },
  { p: 'linux', v: 'detected', kubeNone: true, path: '/docker', see: ['No Docker engine', 'Podman, containerd and containerd (embedded in k3s) were found on this host (not managed by FluxVM).', 'fluxctl docker up'] },
  { p: 'linux', v: 'partial', kubeNone: true, path: '/kubernetes', see: ['version unknown'] },
  { p: 'linux', v: 'none', kubeNone: true, path: '/kubernetes', see: ['none was found on this host'] },
  { p: 'linux', v: 'error', kubeNone: true, path: '/docker', see: ['Could not read what is installed on this host: scan exploded'] },
  { p: 'linux', v: 'old', kubeNone: true, path: '/kubernetes', see: ['This daemon is older than Studio'] },
  { p: 'linux', v: 'detected', kubeNone: false, path: '/', see: ['This machine: demo-host', 'Detected on this host'] },
  { p: 'linux', v: 'detected', kubeNone: false, path: '/host', see: ['Ready to run VMs?', 'KVM (/dev/kvm)', 'IOMMU groups', 'Matrox', 'Intel(R) Xeon(R) E-2336'], not: [/Hypervisor\.framework/] },
  { p: 'macos', v: 'detected', kubeNone: true, path: '/docker', see: ['QEMU was found on this Mac', 'Client tools found: docker CLI 29.0.1, kubectl'] },
  { p: 'macos', v: 'detected', kubeNone: true, path: '/kubernetes', see: ['none was found on this Mac'] },
  { p: 'macos', v: 'detected', kubeNone: false, path: '/', see: ['This machine: Mac', 'macOS arm64'] },
  { p: 'macos', v: 'detected', kubeNone: false, path: '/host', see: ['Apple M6', 'Hypervisor.framework', 'Virtualization.framework (vz backend)', 'Rosetta 2', 'Unified memory', 'Super 2 · Performance 4'], not: [/IOMMU|VFIO|\/dev\/kvm/] },
];

(async () => {
  const browser = await chromium.launch({ ...(process.env.PW_CHROME ? { executablePath: process.env.PW_CHROME } : { channel: 'chrome' }), headless: true });
  const findings = [];
  let n = 0;
  for (const c of CASES) {
    await set({ platform: c.p, variant: c.v, kubeNone: c.kubeNone });
    for (const theme of ['light', 'dark']) {
      for (const w of WIDTHS) {
        const ctx = await browser.newContext({ viewport: { width: w, height: 900 }, reducedMotion: 'reduce', colorScheme: theme });
        await ctx.addInitScript((t) => { try { sessionStorage.setItem('fluxvm.token', 'demo'); localStorage.setItem('fluxvm-theme', t); } catch { /* about:blank */ } }, theme);
        const page = await ctx.newPage();
        const tag = `${c.p}/${c.v}${c.kubeNone ? '/nokube' : ''} ${c.path} ${theme} ${w}px`;
        const bad = (m) => findings.push(`${tag}: ${m}`);
        page.on('console', (m) => m.type() === 'error' && !/status of (404|500)|Failed to load resource/.test(m.text()) && bad('console ' + m.text().slice(0, 140)));
        page.on('pageerror', (e) => bad('exception ' + String(e).slice(0, 140)));
        try {
          await page.goto(`${base}/console/#${c.path}`, { waitUntil: 'load' });
          await page.waitForSelector('main', { timeout: 8000 });
          for (const t of c.see) await page.getByText(t, { exact: false }).filter({ visible: true }).first().waitFor({ timeout: 6000 }).catch(() => bad(`missing "${t}"`));
          const body = await page.locator('main').innerText();
          for (const re of c.not ?? []) if (re.test(body)) bad(`must not show ${re}`);
          const over = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
          if (over > 1) bad(`horizontal overflow ${over}px`);
          if (SHOTS && w === 360 && (c.path === '/kubernetes' || c.path === '/docker' || c.path === '/host' || c.path === '/')) {
            await page.waitForTimeout(300);
            await page.screenshot({ path: `${SHOTS}/${c.p}-${c.v}${c.kubeNone ? '-nokube' : ''}-${c.path.replace('/', '') || 'home'}-${theme}-360.png`, fullPage: true });
          }
        } catch (e) {
          bad('failed: ' + String(e).split('\n')[0].slice(0, 160));
        }
        n++;
        await ctx.close();
      }
    }
  }
  await browser.close();
  const unique = [...new Set(findings)];
  for (const f of unique) console.error('  x ' + f);
  console.log(`${n} page loads (${CASES.length} cases x 2 themes x ${WIDTHS.length} widths), ${unique.length} finding(s)`);
  process.exit(unique.length ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(3); });
