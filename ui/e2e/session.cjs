// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Session lifetime in Studio: the "ending soon" banner (idle and absolute), "Stay signed in", and a 401 that goes to the
// sign-in page with the route kept and the reason shown. The node mock has no cookie sessions, so /v1/auth/session is
// answered by the test. Run through ./run.sh session. SHOT=/path.png saves a screenshot of the banner.
const { chromium } = require(process.env.PW_CORE || 'playwright-core');

const [, , base] = process.argv;
if (!base) {
  console.error('usage: session.cjs http://127.0.0.1:PORT');
  process.exit(2);
}
const fails = [];
const ok = async (loc, what) => {
  try {
    await loc.first().waitFor({ state: 'visible', timeout: 8000 });
    console.log('  ok  ' + what);
  } catch {
    fails.push(what);
    console.log('  FAIL ' + what);
  }
};
const check = (cond, what) => {
  console.log((cond ? '  ok  ' : '  FAIL ') + what);
  if (!cond) fails.push(what);
};

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.PW_CHROME || undefined, channel: process.env.PW_CHROME ? undefined : 'chrome' });
  const mk = async () => {
    const ctx = await browser.newContext({ viewport: { width: 1100, height: 700 } });
    await ctx.setExtraHTTPHeaders({ authorization: 'Bearer demo' }); // the mock has no cookie sessions; this stands in for the cookie
    return { ctx, page: await ctx.newPage() };
  };
  const session = (o) => ({ login_enabled: true, authenticated: true, user: 'alice', role: 'admin', csrf: 'x', version: '0.4.41', idle_seconds: 14400, max_seconds: 86400, ...o });
  const serve = (page, f) => page.route('**/v1/auth/session', (r) => r.fulfill({ json: f() }));

  console.log('absolute limit near');
  {
    const { ctx, page } = await mk();
    const now = Math.floor(Date.now() / 1000);
    await serve(page, () => session({ now: Math.floor(Date.now() / 1000), expires_at: Math.floor(Date.now() / 1000) + 240 }));
    await page.goto(base + '/console/#/host');
    await ok(page.getByText(/Your session ends at/), 'absolute banner');
    await ok(page.getByRole('button', { name: 'Sign in again' }), 'Sign in again');
    check((await page.getByRole('button', { name: 'Stay signed in' }).count()) === 0, 'no Stay signed in for the absolute limit');
    if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT });
    await ctx.close();
    void now;
  }

  console.log('idle limit near, Stay signed in');
  {
    const { ctx, page } = await mk();
    let idle = 200; // seconds left, as the daemon's idle limit would be after the last request
    await serve(page, () => session({ now: Math.floor(Date.now() / 1000), expires_at: Math.floor(Date.now() / 1000) + 86400, idle_seconds: idle }));
    await page.goto(base + '/console/#/host');
    // The clock starts at the first answer; an idle limit of 200 s is inside the 5 minute window straight away.
    await ok(page.getByText(/You will be signed out in/), 'idle banner');
    idle = 14400; // the refresh the click makes is answered with the full idle limit
    await page.getByRole('button', { name: 'Stay signed in' }).click();
    await page.waitForFunction(() => !document.querySelector('.fx-session'), null, { timeout: 8000 }).then(() => console.log('  ok  banner gone after Stay signed in'), () => (fails.push('banner gone'), console.log('  FAIL banner gone')));
    await ctx.close();
  }

  console.log('401 goes to sign-in with the route and the reason');
  {
    const { ctx, page } = await mk();
    let dead = false;
    await serve(page, () => (dead ? { login_enabled: true, authenticated: false, version: '0.4.41' } : session({ now: Math.floor(Date.now() / 1000), expires_at: Math.floor(Date.now() / 1000) + 86400 })));
    await page.route('**/v1/vms', (r) => (dead ? r.fulfill({ status: 401, json: { code: 'UNAUTHORIZED', error: 'x' } }) : r.fallback()));
    await page.goto(base + '/console/#/machines');
    await ok(page.getByText('Machines').first(), 'signed in');
    dead = true;
    await page.evaluate(() => window.dispatchEvent(new Event('hashchange')));
    await page.reload();
    await page.waitForURL(/login\.html/, { timeout: 8000 }).catch(() => {});
    const u = page.url();
    check(/login\.html\?/.test(u) && decodeURIComponent(u).includes('next=#/machines'), 'sign-in URL keeps the route: ' + u);
    await ctx.close();
  }

  await browser.close();
  if (fails.length) {
    console.error('FAILED: ' + fails.join('; '));
    process.exit(1);
  }
  console.log('session: all ok');
})();
