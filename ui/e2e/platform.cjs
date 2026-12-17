// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Platform, Network and Host changes against the node mock: each case opens a page, drives a change through its confirmation (the typed
// name, the preview, the daemon's refusal) and checks what the page says afterwards. Fails on console errors, page errors, failed
// requests (except the refusals a case provokes on purpose) and missing text. Run through ./run.sh platform.
const { chromium } = require(process.env.PW_CORE || 'playwright-core');

const [, , base] = process.argv;
if (!base) {
  console.error('usage: platform.cjs http://127.0.0.1:PORT');
  process.exit(2);
}
const MACOS = { host: { topology: false, hibernate: false }, backends: ['vz'] };

const CASES = [
  { name: 'Storage', path: '/host?tab=storage', see: ['Volume', 'What holds the space', 'db-01', 'Downloaded base images', '212 GiB free'] },
  { name: 'GPU bind needs the address typed', path: '/host?tab=gpus', see: ['GPUs for passthrough', '0000:41:00.0', 'Mediated devices'], run: async (page, ok, bad) => {
    await page.getByRole('button', { name: 'Bind to vfio' }).first().click();
    await ok(page.getByText('may drive the console'), 'preflight preview before binding');
    const go = page.getByRole('button', { name: 'Bind GPU' });
    if (!(await go.isDisabled())) bad('Bind GPU is enabled before the address is typed');
    await page.getByLabel('Confirm by typing').fill('0000:41:00.0');
    await go.click();
    await ok(page.getByText('vfio ready').first(), 'the GPU is vfio ready after the bind');
  } },
  { name: 'GPU without an IOMMU group is refused up front', path: '/host?tab=gpus', see: ['0000:c1:00.0'], run: async (page, ok, bad) => {
    const rows = page.locator('tr', { hasText: '0000:c1:00.0' });
    if (!(await rows.getByRole('button', { name: 'Bind to vfio' }).isDisabled())) bad('a GPU with no IOMMU group can be bound');
  } },
  { name: 'Mediated device create and remove', path: '/host?tab=gpus', see: ['nvidia-558', '6b2f7b0e-2f0a-4a77-9a3e-0d5f5e9f1c11'], run: async (page, ok, bad) => {
    if (!(await page.getByRole('button', { name: 'Remove 6b2f7b0e-2f0a-4a77-9a3e-0d5f5e9f1c11' }).isDisabled())) bad('a device a machine lists can be removed');
    await page.getByRole('button', { name: /New device/ }).click();
    await page.getByLabel('Created by').selectOption('0000:41:00.0');
    await page.getByLabel('Type').selectOption('nvidia-558');
    await page.getByRole('button', { name: 'Create' }).click();
    await ok(page.getByText('Device created'), 'toast after create');
    await page.getByRole('button', { name: 'Remove 0c9d52b3-8a5e-4a2b-8d36-5a4f2c8e7b21' }).click();
    const rm = page.getByRole('button', { name: 'Remove device' });
    if (!(await rm.isDisabled())) bad('Remove device is enabled before the UUID is typed');
    await page.getByLabel('Confirm by typing').fill('0c9d52b3-8a5e-4a2b-8d36-5a4f2c8e7b21');
    await rm.click();
    await ok(page.getByText('Device removed'), 'toast after remove');
  } },
  { name: 'Apple host', path: '/host?tab=apple', macos: true, see: ['This host', 'What this Mac can do', 'macOS restore image', 'needs a runner signed with com.apple.vm.networking'], run: async (page, ok, bad) => {
    await page.getByRole('button', { name: /^Download$/ }).click();
    const go = page.getByRole('button', { name: 'Download' }).last();
    if (!(await go.isDisabled())) bad('the restore image downloads before the build is typed');
    await page.getByLabel('Confirm by typing').fill('25B78');
    await go.click();
    await ok(page.getByText('The restore image is in the cache'), 'download confirmation');
  } },
  { name: 'Observe', path: '/network?tab=observe', see: ['Live flows', 'github.com', 'Roll-up history', 'Heaviest peers', 'Datapath flows (Hubble view)', 'POLICY_DENIED'], run: async (page, ok, bad) => {
    await page.getByLabel('Verdict', { exact: true }).first().selectOption('denied');
    await ok(page.getByText('tcp/25 not allowed'), 'denied flows after filtering by verdict');
    await page.getByLabel('Host address').fill('web');
    await ok(page.getByText('The host is an IP address'), 'a bad host is explained, not sent');
  } },
  { name: 'Capture', path: '/network?tab=capture', see: ['Packet capture', 'No capture running'], run: async (page, ok, bad) => {
    await page.getByRole('button', { name: /Start capture/ }).first().click();
    const sheet = page.locator('.fx-sheet');
    await sheet.getByLabel('Machine', { exact: true }).selectOption({ label: 'web-01' });
    await ok(page.getByText('Give at least one of host, port or protocol'), 'the daemon\'s no-filter refusal is explained before sending');
    await sheet.getByLabel('Port', { exact: true }).fill('443');
    await sheet.getByLabel('Confirm by typing').fill('web-01');
    await page.getByRole('button', { name: 'Start capture' }).last().click();
    await ok(page.getByText('port 443'), 'the session appears');
    await page.getByRole('button', { name: /Stop/ }).first().click();
    await page.getByLabel('Confirm by typing').fill('web-01');
    await page.getByRole('button', { name: 'Stop and discard' }).click();
    await ok(page.getByText('No capture running'), 'the session is gone after stopping');
  } },
  { name: 'Network details and remote identities', path: '/network?tab=vnets', see: ['Virtual networks'], run: async (page, ok, bad) => {
    await page.getByRole('button', { name: 'Details of network 100' }).click();
    await ok(page.getByText('198.51.100.7 → 10.20.0.5'), 'floating IP in the detail');
    await page.keyboard.press('Escape');
    await page.goto(`${base}/console/#/network?tab=inspect`);
    await page.getByRole('button', { name: 'Add or update' }).click();
    const sheet = page.locator('.fx-sheet');
    await sheet.getByLabel('Identity', { exact: true }).fill('5000');
    await sheet.getByLabel('CIDRs', { exact: true }).fill('10.1.0.0/16 nope');
    await ok(page.getByText('nope is not a CIDR'), 'a bad CIDR is explained');
    await sheet.getByLabel('CIDRs', { exact: true }).fill('10.1.0.0/16');
    await sheet.getByRole('button', { name: 'Save' }).click();
    await ok(page.getByText('Identity 5000 saved'), 'remote identity saved');
    await page.getByLabel('Identity to remove').fill('5000');
    await page.getByRole('button', { name: 'Remove identity' }).click();
    const rm = page.getByRole('button', { name: 'Remove', exact: true });
    if (!(await rm.isDisabled())) bad('the identity is removed before its number is typed');
    await page.getByLabel('Confirm by typing').fill('5000');
    await rm.click();
    await ok(page.getByText('Identity 5000 removed'), 'remote identity removed');
  } },
  { name: 'Outbound redirect rules and DNS refresh', path: '/network', see: ['Outbound redirect rules (nftables)', 'redirect to :18080'], run: async (page, ok) => {
    await page.goto(`${base}/console/#/network?tab=policies`);
    await page.getByRole('button', { name: /Refresh DNS names/ }).click();
    await ok(page.getByText('1 DNS-based policy was refreshed.'), 'refresh result');
  } },
  { name: 'Kubernetes upgrade and backups', path: '/kubernetes?view=operations', see: ['Cluster operations: dev', 'Backups: dev', 'Recent operations'], run: async (page, ok, bad) => {
    await page.getByRole('button', { name: 'Change schedule' }).click();
    await page.getByLabel('Back up every (hours)').fill('0');
    await ok(page.getByText('How often is a whole number of hours from 1 to 720'), 'schedule limits are explained');
    await page.getByLabel('Back up every (hours)').fill('12');
    await page.getByRole('button', { name: 'Save schedule' }).click();
    await ok(page.getByText('Backup schedule saved'), 'schedule saved');
    await page.getByRole('button', { name: /Upgrade k3s/ }).click();
    await ok(page.getByText('Upgrade dev from v1.33.1 to v1.34.0'), 'plan preview before upgrading');
    const go = page.getByRole('button', { name: 'Back up and upgrade' });
    if (!(await go.isDisabled())) bad('the upgrade starts before the cluster name is typed');
    await page.getByLabel('Confirm name').fill('dev');
    await go.click();
    await ok(page.getByText('Upgrade finished'), 'the upgrade ran to the end and says so');
    await page.getByRole('button', { name: 'Show output' }).first().click();
    await ok(page.getByText('backing up the cluster'), 'recent operations show their output');
  } },
  { name: 'Mac disk', path: '/mac', see: ['macOS instances'], run: async (page, ok) => {
    await page.getByRole('tab', { name: 'Disk' }).click().catch(() => page.getByText('Disk', { exact: true }).first().click());
    await ok(page.getByText('What a prune would free'), 'prune preview');
    await ok(page.getByText('nothing (would be pruned with --volumes)'), 'unused volume named');
    await ok(page.getByText('Studio only shows this'), 'Studio says it does not prune');
  } },
  { name: 'Read-only role', path: '/host?tab=gpus', readOnly: true, see: ['needs the admin role'], run: async (page, ok, bad) => {
    if (!(await page.getByRole('button', { name: 'Bind to vfio' }).first().isDisabled())) bad('a read-only session can start a bind');
  } },
];

(async () => {
  const launch = process.env.PW_CHROME ? { executablePath: process.env.PW_CHROME } : { channel: 'chrome' };
  const browser = await chromium.launch({ ...launch, headless: true });
  const findings = [];
  for (const c of CASES) {
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 900 }, reducedMotion: 'reduce' });
    await ctx.addInitScript(() => { try { sessionStorage.setItem('fluxvm.token', 'demo'); } catch { /* about:blank */ } });
    const page = await ctx.newPage();
    const bad = (m) => findings.push(`${c.name}: ${m}`);
    page.on('console', (m) => m.type() === 'error' && !/status of 4\d\d/.test(m.text()) && !/403/.test(m.text()) && bad('console ' + m.text().slice(0, 160)));
    page.on('pageerror', (e) => bad('exception ' + String(e).slice(0, 160)));
    page.on('response', (r) => r.status() >= 400 && !(c.readOnly && r.status() === 403) && bad(`HTTP ${r.status()} ${new URL(r.url()).pathname}`));
    if (c.macos) await page.route('**/v1/runtime/capabilities', (r) => r.fulfill({ json: MACOS }));
    if (c.readOnly) await page.route('**/v1/egress/check', (r) => r.fulfill({ status: 403, json: { error: 'admin role required' } }));
    if (c.readOnly) await page.route('**/v1/auth/session', (r) => r.fulfill({ json: { login_enabled: true, authenticated: true, role: 'read-only', csrf: 'x' } }));
    const ok = async (loc, what) => { await loc.filter({ visible: true }).first().waitFor({ timeout: 6000 }).catch(() => bad(`missing: ${what}`)); };
    try {
      await page.goto(`${base}/console/#${c.path}`, { waitUntil: 'load' });
      await page.waitForSelector('main', { timeout: 8000 }).catch(() => bad('no main element rendered'));
      for (const t of c.see) await ok(page.getByText(t, { exact: false }), `text "${t}"`);
      if (c.run) await c.run(page, ok, bad);
      await page.waitForTimeout(400);
    } catch (e) {
      bad('interaction failed: ' + String(e).split('\n')[0].slice(0, 200));
    }
    console.log(`${findings.some((f) => f.startsWith(c.name + ':')) ? 'FAIL' : 'ok  '} ${c.name}`);
    await ctx.close();
  }
  await browser.close();
  const unique = [...new Set(findings)];
  for (const f of unique) console.error('  x ' + f);
  console.log(`${CASES.length} cases checked, ${unique.length} finding(s)`);
  process.exit(unique.length ? 1 : 0);
})().catch((e) => {
  console.error(e);
  process.exit(3);
});
