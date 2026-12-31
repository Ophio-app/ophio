// SPDX-License-Identifier: Apache-2.0
// Run from client/ with OPHIO_PERSONAL_SIGNING=1. Only artificial local data.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { createServer } from 'vite';

assert.equal(process.env.OPHIO_PERSONAL_SIGNING, '1');
const server = await createServer({ mode: 'sim', server: { port: 0, strictPort: false, host: '127.0.0.1' } });
let browser;
try {
  await server.listen();
  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, colorScheme: 'dark' });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(8000);
  await page.goto(server.resolvedUrls.local[0]);
  const settings = page.locator('.ctx').getByRole('button', { name: 'Settings', exact: true });
  const back = page.locator('.bar').getByRole('button', { name: 'Close', exact: true });
  await settings.waitFor();
  await page.waitForFunction(() => localStorage.getItem('diagnostics.trouble.v1')?.includes('"route":"/work"'));

  // Suppress only the app's action on an existing control, leaving real
  // pointer events, press feedback and the rest of the screen intact.
  await page.waitForTimeout(900);
  await page.evaluate(() => {
    let left = 4;
    document.addEventListener('click', function block(e) {
      if (!e.target.closest('.ctx button[aria-label="Settings"]')) return;
      e.stopPropagation();
      if (!--left) document.removeEventListener('click', block, true);
    }, true);
  });
  await settings.tap();
  await page.waitForTimeout(1150);
  for (let i = 0; i < 3; i++) { await settings.tap(); await page.waitForTimeout(130); }
  await page.waitForTimeout(1150);
  await page.evaluate(() => window.__sim.latency(1650));
  await settings.tap();
  await back.waitFor();
  await page.waitForTimeout(2150);
  await back.tap();
  await page.evaluate(() => {
    window.__sim.latency(0);
    const host = window.__sim.host;
    const query = host.query.bind(host);
    host.query = (q, ...args) => q.kind === 'readiness'
      ? Promise.reject({ code: 'permission_denied', message: 'private-refusal' }) : query(q, ...args);
  });
  await settings.tap();
  await back.waitFor();
  await page.waitForTimeout(200);
  await back.tap();
  await settings.waitFor();
  await page.evaluate(async () => {
    const { toast } = await import('/src/design/Toast.tsx');
    toast('Copy is unavailable. Select the text to copy it.', { tone: 'stop', code: 'permission_denied' });
    setTimeout(() => { throw new Error('private-exception'); }, 0);
  });
  await page.waitForFunction(() => localStorage.getItem('diagnostics.trouble.v1')?.includes('"kind":"crash"'));
  await page.evaluate(() => window.dispatchEvent(new Event('pagehide')));
  await page.waitForFunction(() => window.__sim.trouble?.some(line => line.kind === 'crash'));
  const lines = await page.evaluate(() => window.__sim.trouble);
  for (const line of lines) console.log(JSON.stringify(line));
  assert.deepEqual(errors, ['private-exception']);
  assert.doesNotMatch(JSON.stringify(lines), /private-(?:exception|refusal)/);
  assert.ok(lines.every(l => l.device && l.received_at && l.v === 1 && l.seq && l.session && l.app));
  assert.ok(lines.some(l => l.kind === 'tap_nothing' && l.control === 'Settings' && l.why === 'no_change'));
  assert.ok(lines.some(l => l.kind === 'tap_repeated' && l.control === 'Settings' && l.count === 3));
  assert.ok(lines.some((l, i) => l.kind === 'tap' && l.control === 'Settings' && lines[i + 1]?.route === '/settings'));
  assert.ok(lines.some(l => l.kind === 'screen' && l.from === '/settings' && l.stayed_ms < 1000));
  assert.ok(lines.some(l => l.kind === 'shown' && l.tone === 'error' && l.code === 'permission_denied' && l.text === ''));
  assert.ok(lines.some(l => l.kind === 'request' && l.name === 'readiness' && !l.ok && l.error === 'permission_denied'));
  assert.ok(lines.some(l => l.kind === 'request' && l.name === 'readiness' && l.ok && l.ms > 1500));
  assert.ok(lines.some(l => l.kind === 'crash' && l.message === 'js:Error'));
  await page.waitForFunction(() => localStorage.getItem('diagnostics.trouble.v1') === '[]');
} finally {
  await browser?.close();
  await server.close();
}
