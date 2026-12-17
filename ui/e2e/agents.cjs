// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

// Agent session and sandbox pages end to end against the mock node API: every tab of a session (files, workbench, history,
// checkpoints, access) and of a sandbox, with real interactions (edit and save, approve and run, upload in chunks, mint a token
// and see it only once, go back with a typed confirmation, apply a changeset), and the read-only role. At each width and theme it
// fails on console errors, page errors, unexpected failed requests, horizontal overflow, controls without a name and a page
// without exactly one <h1>. Run through ./run.sh agents. `--shots DIR` saves 360 px screenshots.
const { chromium } = require(process.env.PW_CORE || 'playwright-core');
const fs = require('node:fs');

const [, , base, ...rest] = process.argv;
if (!base) { console.error('usage: agents.cjs http://127.0.0.1:PORT [--widths 360,390] [--shots DIR]'); process.exit(2); }
const arg = (k) => (rest.includes(k) ? rest[rest.indexOf(k) + 1] : '');
const widths = (arg('--widths') || '360,390,414,1280').split(',').map(Number);
const shotsDir = arg('--shots');
if (shotsDir) fs.mkdirSync(shotsDir, { recursive: true });
const S1 = 'a1b2c3d4-0000-0000-0000-000000000001';
const S3 = 'a1b2c3d4-0000-0000-0000-000000000003';

// Answers the page is meant to get (the browser logs each as a console error).
const EXPECTED = [
  [428, /\/exec$/], [409, /\/screen\/wait$/], [500, /\/sandboxes\/sb-2\/inspect$/], [409, /\/git\/branch$/], [409, /\/promote$/],
];

let lastPage = null;
(async () => {
  const browser = await chromium.launch({ ...(process.env.PW_CHROME ? { executablePath: process.env.PW_CHROME } : { channel: 'chrome' }), headless: true });
  const findings = [];
  let views = 0, steps = 0;
  for (const theme of ['dark', 'light']) {
    for (const width of widths) {
      for (const token of ['demo', 'viewer']) {
        const ctx = await browser.newContext({ viewport: { width, height: 900 }, reducedMotion: 'reduce', permissions: ['clipboard-read', 'clipboard-write'] });
        await ctx.addInitScript(([t, tk]) => { sessionStorage.setItem('fluxvm.token', tk); localStorage.setItem('fluxvm-theme', t); }, [theme, token]);
        await ctx.request.post(`${base}/v1/agents/sessions/__reset`, { headers: { Authorization: 'Bearer demo' } });
        const page = await ctx.newPage();
        page.setDefaultTimeout(8000);
        lastPage = page;
        let where = '';
        const bad = (m) => findings.push(`${token} @${width}px ${theme} ${where}: ${m}`);
        const expected = (status, url) => (token === 'viewer' && (status === 403 || (status === 404 && /\/v1\/(environment|host\/details)$/.test(new URL(url).pathname)))) || EXPECTED.some(([s, re]) => s === status && re.test(new URL(url).pathname));
        let expectedSeen = 0;
        page.on('console', (m) => m.type() === 'error' && !(/status of (4|5)\d\d/.test(m.text()) && expectedSeen-- > 0) && bad('console ' + m.text().slice(0, 160)));
        page.on('pageerror', (e) => bad('exception ' + String(e).slice(0, 160)));
        page.on('response', (r) => { if (r.status() >= 400) { if (expected(r.status(), r.url())) expectedSeen++; else bad(`HTTP ${r.status()} ${new URL(r.url()).pathname}`); } });
        const ok = async (loc, what, timeout = 5000) => { steps++; try { await loc.first().waitFor({ state: 'visible', timeout }); } catch { bad(`missing: ${what}`); } };
        const gone = async (loc, what) => { steps++; try { await loc.first().waitFor({ state: 'detached', timeout: 3000 }); } catch { bad(`still there: ${what}`); } };
        const absent = async (text, what) => { steps++; const t = await page.locator('body').innerText(); if (t.includes(text)) bad(`${what} is on the page`); };
        const go = async (path) => { where = path; await page.goto(`${base}/console/#${path}`, { waitUntil: 'load' }); await page.waitForSelector('main', { timeout: 8000 }).catch(() => bad('no <main>')); await page.waitForTimeout(500); };
        const audit = async (label) => {
          views++;
          const r = await page.evaluate(() => {
            const out = { overflow: document.documentElement.scrollWidth - window.innerWidth, h1: document.querySelectorAll('h1').length, unnamed: [] };
            const named = (el) => el.getAttribute('aria-label') || el.getAttribute('aria-labelledby') || el.getAttribute('title') || (el.textContent || '').trim() || (el.id && document.querySelector(`label[for="${el.id}"]`)) || el.closest('label') || el.getAttribute('placeholder');
            for (const el of document.querySelectorAll('button, a[href], input:not([type=hidden]), select, textarea')) if (!named(el)) out.unnamed.push(el.tagName.toLowerCase() + (el.className ? '.' + String(el.className).split(' ')[0] : ''));
            return out;
          });
          if (r.overflow > 1) bad(`${label}: horizontal overflow by ${r.overflow}px`);
          if (r.h1 !== 1) bad(`${label}: ${r.h1} <h1> elements`);
          for (const u of [...new Set(r.unnamed)]) bad(`${label}: control without an accessible name: ${u}`);
        };
        const shot = async (name) => { if (shotsDir && width === 360 && (token === 'demo' || name === 'role-denied')) await page.screenshot({ path: `${shotsDir}/${name}-${theme}.png`, fullPage: false }); };
        const tab = async (name) => { await page.getByRole('tab', { name }).click(); await page.waitForTimeout(250); };
        const seg = async (name) => { await page.getByRole('radio', { name }).click(); await page.waitForTimeout(250); };
        const btn = (name, exact = true) => page.getByRole('button', { name, exact });
        const dbtn = (name) => page.getByRole('dialog').getByRole('button', { name, exact: true });

        if (token === 'viewer') {
          // Read-only: everything can be looked at, every changing control says why it is off.
          await go(`/agents/${S1}?tab=access`);
          await ok(page.getByText('signed in as read-only', { exact: false }), 'read-only banner on the access tab');
          for (const n of ['Create token', 'New grant', 'Revoke all']) { steps++; const b = btn(n).first(); if (await b.isEnabled().catch(() => false)) bad(`"${n}" is enabled for a read-only sign-in`); }
          await audit('viewer access'); await shot('role-denied');
          await go(`/agents/${S1}?tab=files`);
          await ok(page.getByText('README.md'), 'files listed read-only');
          await page.getByText('README.md').click();
          await ok(page.getByRole('textbox', { name: 'Contents' }), 'file shown');
          steps++; if (await btn('Save').isEnabled()) bad('Save is enabled for a read-only sign-in');
          await go('/sandboxes/sb-1?tab=changes');
          await ok(page.getByText('signed in as read-only', { exact: false }), 'read-only banner on a sandbox');
          steps++; if (await btn('Speculate').isEnabled()) bad('Speculate is enabled for a read-only sign-in');
          await audit('viewer sandbox');
          await ctx.close();
          continue;
        }

        // ---------------------------------------------------------------- the list of sessions
        await go('/agents');
        await ok(page.getByText('claude-code').first(), 'session list');
        await audit('agents'); await shot('sessions');
        await page.getByRole('button', { name: 'Delete session' }).first().click();
        await ok(page.getByRole('dialog', { name: 'Delete this session?' }), 'delete asks first');
        steps++; if (await dbtn('Delete session').isEnabled()) bad('delete is enabled before the name is typed');
        await page.getByRole('textbox', { name: /Type .* to confirm/ }).fill('claude-code');
        steps++; if (!(await dbtn('Delete session').isEnabled())) bad('delete stays disabled after the name is typed');
        await page.keyboard.press('Escape');

        // ---------------------------------------------------------------- files: edit, big file, delete
        await go(`/agents/${S1}?tab=files`);
        await ok(page.getByText('README.md'), 'file list');
        await page.getByRole('cell', { name: 'README.md', exact: true }).click();
        const box = page.getByRole('textbox', { name: 'Contents' });
        await ok(box, 'editor');
        await box.fill('# demo\n\nedited in Studio\n');
        await btn('Save').click();
        await ok(page.getByText('Saved README.md'), 'save toast');
        await shot('files-editor'); await audit('files editor');
        await btn('Close').click();
        await page.getByRole('cell', { name: 'dump.log', exact: true }).click();
        await ok(page.getByText('too big to edit here'), 'big file notice');
        await btn('Read the start').click();
        await ok(page.getByText('line 000000 of the log'), 'first slice');
        await btn('Next').click();
        await ok(page.getByText(/Bytes 65,536/), 'second slice');
        await btn('Compute SHA-256').click();
        await ok(page.getByText('sha256 abab'), 'checksum');
        await shot('files-big'); await audit('files big');
        await page.getByRole('button', { name: 'Delete', exact: true }).last().click();
        await ok(page.getByRole('dialog', { name: 'Delete this file?' }), 'delete file asks');
        await page.keyboard.press('Escape');
        await page.getByLabel('New file name').fill('notes.md');
        await btn('New file').click();
        await ok(page.getByText('New file contents'), 'new file editor');

        // ---------------------------------------------------------------- workbench
        await go(`/agents/${S1}?tab=workbench`);
        await page.getByRole('textbox', { name: 'Command' }).fill('ls -la');
        await btn('Run').click();
        await ok(page.getByText('$ ls -la'), 'run output');
        await page.getByRole('textbox', { name: 'Command' }).fill('false');
        await btn('Run').click();
        await ok(page.getByText('exit 1').first(), 'failed run is shown');
        await page.getByRole('textbox', { name: 'Command' }).fill('git push origin main');
        await btn('Run').click();
        await ok(page.getByText('This command needs an approval'), 'approval card');
        await shot('workbench-approval'); await audit('workbench approval');
        await btn('Approve and run').click();
        await ok(page.getByText('$ git push origin main'), 'ran after approval');
        await audit('workbench runs'); await shot('workbench-run');
        await seg('Git');
        await ok(page.getByText('src/main.rs').first(), 'git status');
        await page.getByText('src/main.rs').first().click();
        await ok(page.getByText('println!("hello, agent");'), 'diff');
        await page.getByRole('textbox', { name: 'Message' }).fill('Say hello to the agent');
        await btn('Commit').click();
        await ok(page.getByText('Nothing to commit.'), 'clean after commit');
        await page.getByRole('textbox', { name: 'Name', exact: true }).fill('main');
        await btn('Create and switch').click();
        await ok(page.getByText(/already exists/), 'branch error text');
        await page.getByRole('textbox', { name: 'Name', exact: true }).fill('-bad');
        await btn('Create and switch').click();
        await ok(page.getByText(/Use letters, digits/), 'branch name checked before sending');
        await shot('workbench-git'); await audit('workbench git');
        await seg('Uploads');
        await ok(page.getByText('/workspace/data/big.csv'), 'open upload listed');
        await page.getByLabel('File', { exact: true }).setInputFiles({ name: 'blob.bin', mimeType: 'application/octet-stream', buffer: Buffer.alloc(5 * 1024 * 1024 + 10, 7) });
        await ok(page.locator('input[value="/workspace/blob.bin"]'), 'destination filled in');
        await page.getByRole('button', { name: /^Upload/ }).click();
        await ok(page.getByRole('cell', { name: /blob\.bin/ }).locator('..').getByText('complete'), 'upload completed', 15000);
        await page.locator('#fx-resume-pick').evaluate(() => 0);
        await page.getByRole('button', { name: 'Continue' }).first().click();
        await page.locator('#fx-resume-pick').setInputFiles({ name: 'big.csv', mimeType: 'text/csv', buffer: Buffer.alloc(9437184, 1) });
        await ok(page.getByRole('cell', { name: /big\.csv/ }).locator('..').getByText('complete'), 'resumed upload completed', 15000);
        await shot('workbench-uploads'); await audit('workbench uploads');
        await seg('Previews');
        await page.getByLabel('Guest port').first().fill('3000');
        await btn('Create preview URL').click();
        await ok(page.getByText('is shown only now'), 'preview shown once');
        const url = await page.getByTestId('secret').innerText();
        steps++; if (!/\/preview\/[0-9a-f]{64}\/$/.test(url)) bad(`preview URL looks wrong: ${url.slice(0, 80)}`);
        await shot('workbench-preview-once');
        await btn('I have copied it').click();
        await absent(url.split('/preview/')[1].replace('/', ''), 'the preview token after it was dismissed');
        await page.getByRole('button', { name: 'Close', exact: true }).first().click();
        await ok(page.getByRole('dialog', { name: 'Close this preview?' }), 'closing a preview asks');
        await page.keyboard.press('Escape');
        await btn('Start the browser').click();
        await ok(page.getByText('The DevTools address'), 'browser started');
        await audit('workbench previews');
        await seg('Environment');
        await btn('Check now').click();
        await ok(page.getByText('Browser (DevTools): missing'), 'probe result');
        await btn('Show the command').click();
        await ok(page.getByText(/ssh -i/), 'ssh command');
        await btn('Wait').click();
        await ok(page.getByText(/no display/), 'screen error text');
        await shot('workbench-env'); await audit('workbench env');

        // ---------------------------------------------------------------- history
        await go(`/agents/${S1}?tab=history`);
        await ok(page.getByText('Before: make test'), 'rewind points');
        await shot('history-rewind'); await audit('history rewind');
        await page.getByRole('button', { name: 'Pin' }).first().click();
        await ok(page.getByText('Pinned').first(), 'pin toast');
        await page.getByRole('button', { name: 'Go back here' }).first().click();
        await ok(page.getByRole('dialog', { name: 'Put the session back?' }), 'undo asks');
        steps++; if (await dbtn('Go back').isEnabled()) bad('Go back is enabled before undo is typed');
        await page.getByRole('textbox', { name: /Type undo/ }).fill('undo');
        await dbtn('Go back').click();
        await ok(page.getByText('The session is back at that point'), 'undo done');
        await page.getByLabel('Test command').fill('npm test');
        await btn('Search').click();
        await ok(page.getByRole('dialog', { name: 'Restore the session several times?' }), 'bisect asks');
        await dbtn('Start the search').click();
        await ok(page.getByText('first bad command'), 'bisect verdict');
        await page.getByRole('button', { name: 'Branch' }).first().click();
        await ok(page.getByRole('dialog', { name: 'Start sessions from this point' }), 'branch sheet');
        await dbtn('Start').click();
        await ok(page.getByText(/Started 1 session/), 'branch result');
        await seg('Timeline');
        await ok(page.getByText('exec.refused'), 'timeline');
        await page.getByLabel('Filter the timeline').fill('refused');
        await gone(page.getByText('vm.started'), 'filtered-out step');
        await shot('history-timeline'); await audit('history timeline');
        await seg('Replay');
        await btn('Show what would run').click();
        await ok(page.getByText('npm install').first(), 'replay preview');
        await ok(page.getByText(/cannot be replayed/), 'skipped actions are named');
        await page.getByLabel('Run them in').selectOption({ index: 1 });
        await btn('Run the replay').click();
        await page.getByRole('textbox', { name: /Type replay/ }).fill('replay');
        await page.getByRole('dialog').getByRole('button', { name: 'Run the replay' }).click();
        await ok(page.getByText('stopped: a command failed'), 'replay result');
        await shot('history-replay'); await audit('history replay');
        await seg('Promote');
        await ok(page.getByText('Not a fork'), 'promote explains a non-fork');
        await go(`/agents/${S3}?tab=history`);
        await seg('Promote');
        await btn('Review the changes').click();
        await ok(page.getByText('both sides changed it'), 'conflict shown');
        steps++; if (await page.getByRole('button', { name: /^Promote \d/ }).isEnabled()) bad('promote is enabled with conflicts and no choice');
        await page.getByLabel(/Apply the clean changes/).check();
        await page.getByRole('button', { name: /^Promote \d/ }).click();
        await page.getByRole('textbox', { name: /Type promote/ }).fill('promote');
        await page.getByRole('dialog').getByRole('button', { name: 'Promote' }).click();
        await ok(page.getByText(/pre-promote-a1b2c3d4/), 'promoted, with the undo checkpoint named');
        await shot('history-promote'); await audit('history promote');

        // ---------------------------------------------------------------- access
        await go(`/agents/${S1}?tab=access`);
        await ok(page.getByText('ci-runner'), 'token listed');
        await absent('must-never-render', 'a token hash');
        await page.getByLabel('Label (optional)').fill('deploy-bot');
        await btn('Create token').click();
        await ok(page.getByText('is shown only now'), 'token shown once');
        const secret = await page.getByTestId('secret').innerText();
        steps++; if (!/^fxs_/.test(secret)) bad('token secret missing');
        await shot('access-token-once'); await audit('access token');
        await btn('I have copied it').click();
        await absent(secret, 'the token secret after it was dismissed');
        await ok(page.getByText('deploy-bot'), 'new token listed');
        await page.getByRole('button', { name: 'Revoke', exact: true }).first().click();
        await ok(page.getByRole('dialog', { name: 'Revoke this token?' }), 'revoke asks');
        await page.keyboard.press('Escape');
        await ok(page.getByText('api.github.com'), 'grant listed');
        await btn('New grant').click();
        await page.getByLabel('Secret name').fill('npm');
        await page.getByLabel('Secret value').fill('hunter2');
        await page.getByLabel('Hosts').fill('registry.npmjs.org');
        await page.getByRole('dialog').getByRole('button', { name: 'Create grant' }).click();
        await ok(page.getByText('registry.npmjs.org').first(), 'grant created');
        await absent('hunter2', 'the grant secret');
        await btn('Revoke all').click();
        await page.getByRole('textbox', { name: /Type revoke all/ }).fill('revoke all');
        await page.getByRole('dialog').getByRole('button', { name: 'Revoke all' }).click();
        await ok(page.getByText('This session holds no credentials.'), 'grants revoked');
        await audit('access'); await shot('access');
        await go(`/agents/${S1}?tab=approvals`);
        await ok(page.getByText('git push origin dev'), 'approval listed');
        await page.getByRole('button', { name: 'Deny' }).first().click();
        await ok(page.getByRole('dialog', { name: 'Deny this request?' }), 'deny asks');
        await dbtn('Deny').click();
        await ok(page.getByText('Denied').first(), 'denied');
        await audit('approvals'); await shot('approvals');
        await go(`/agents/${S1}?tab=checkpoints`);
        await ok(page.getByText('cp-1'), 'checkpoints');
        await audit('checkpoints');

        // ---------------------------------------------------------------- sandboxes
        await go('/sandboxes');
        await ok(page.getByRole('heading', { name: 'Warm pool' }), 'warm pool card');
        await ok(page.getByText('Native container (shares the host kernel, starts fastest)'), 'runtimes card');
        await ok(page.getByText('unprivileged user namespaces are off'), 'runtime warning shown with its fix');
        await page.getByLabel('Slots to have ready').fill('99');
        await btn('Fill the pool').click();
        await ok(page.getByText('Use a whole number from 1 to 64.'), 'warm count checked');
        await page.getByLabel('Slots to have ready').fill('3');
        await btn('Fill the pool').click();
        await btn('Fill the pool').last().click();
        await ok(page.getByText(/Warming up to 3/), 'warm started');
        await audit('sandboxes'); await shot('sandboxes');
        await go('/sandboxes/sb-1');
        await page.getByRole('textbox', { name: 'Command' }).first().fill('npm install');
        await ok(page.getByText('Dry run').first(), 'dry-run card');
        await page.getByRole('textbox', { name: 'Command' }).last().fill('touch out.txt');
        await btn('Dry run').click();
        await ok(page.getByText('undone via workspace copy'), 'dry run result');
        await shot('sandbox-dryrun'); await audit('sandbox run');
        await tab('Changes');
        await ok(page.getByText('npm install left-pad'), 'changeset');
        await page.getByRole('button', { name: 'Details' }).first().click();
        await ok(page.getByText('may already have happened for real', { exact: false }), 'side effects explained');
        await shot('sandbox-changeset'); await audit('sandbox changeset');
        await page.keyboard.press('Escape');
        await page.getByRole('button', { name: 'Approve' }).first().click();
        await page.getByRole('button', { name: 'Apply' }).first().click();
        await ok(page.getByRole('dialog', { name: 'Apply this changeset?' }), 'apply asks');
        await page.getByRole('dialog').getByRole('button', { name: 'Apply' }).click();
        await ok(page.getByText('Applied').first(), 'applied');
        await btn('Record a baseline').click();
        await page.getByRole('dialog').getByRole('button', { name: 'Record baseline' }).click();
        await ok(page.getByText(/Baseline taken: 44 files/), 'baseline');
        await btn('What changed since?').click();
        await ok(page.getByText('/workspace/new.txt'), 'changes since baseline');
        await audit('sandbox changes');
        await tab('Files');
        await page.getByLabel('File path').fill('/workspace/notes.txt');
        await btn('Read').click();
        await ok(page.getByRole('textbox', { name: 'Contents' }), 'sandbox file read');
        await page.getByRole('textbox', { name: 'Contents' }).fill('remember the milk and the eggs\n');
        await btn('Write file').click();
        await page.getByRole('dialog').getByRole('button', { name: 'Write' }).click();
        await ok(page.getByText('Wrote notes.txt'), 'sandbox file written');
        await audit('sandbox files'); await shot('sandbox-files');
        await tab('Access grants');
        await ok(page.getByText('registry.npmjs.org'), 'sandbox grant');
        await audit('sandbox grants');
        await tab('Runtime');
        await ok(page.getByText('Unit file'), 'runtime unit');
        await audit('sandbox runtime'); await shot('sandbox-runtime');
        await go('/sandboxes/sb-2?tab=runtime');
        await ok(page.getByText('Not a native container sandbox'), 'non-container explained');
        await shot('sandbox-runtime-empty'); await audit('sandbox runtime empty');
        await ctx.close();
      }
    }
  }
  await browser.close();
  const unique = [...new Set(findings)];
  for (const f of unique) console.error('  x ' + f);
  console.log(`${views} page views and ${steps} checks across ${widths.length} widths, light and dark, admin and read-only: ${unique.length} finding(s)`);
  process.exit(unique.length ? 1 : 0);
})().catch(async (e) => { console.error(e); if (lastPage) await lastPage.screenshot({ path: (shotsDir || '/tmp') + '/agents-fail.png' }).catch(() => {}); process.exit(3); });
