// Screenshot proof against the *public HTTPS* deployment.
//
//   BASE=https://apps.dymitruk.com/camelup node verify/deployed.mjs
//
// Loads BASE/?token=<token> in headless Chromium, waits for the wasm board,
// asserts #fatal is absent + a real canvas exists, and saves verify/deployed.png.
// The token is read from $CAMELUP_TOKEN_FILE (default
// ~/.hermes/credentials/camelup-token) and redacted from every printed line.
import { createRequire } from 'node:module';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const HERE = dirname(fileURLToPath(import.meta.url));
const BASE = process.env.BASE || 'https://apps.dymitruk.com/camelup';
const TOKEN_FILE = process.env.CAMELUP_TOKEN_FILE || `${process.env.HOME}/.hermes/credentials/camelup-token`;
const TOKEN = readFileSync(TOKEN_FILE, 'utf8').trim();
const CHROMIUM = process.env.CHROMIUM_BIN || '/usr/bin/chromium';
const redact = (text) => String(text).split(TOKEN).join('***');

const candidates = [
  process.env.PLAYWRIGHT_CORE,
  '/home/ubuntu/.npm/_npx/f0a362733743bae2/node_modules/playwright-core',
  `${process.env.HOME}/.npm-global/lib/node_modules/openclaw/node_modules/playwright-core`,
].filter(Boolean);
let chromium = null;
for (const candidate of candidates) {
  try {
    ({ chromium } = require(candidate));
    break;
  } catch {
    /* next */
  }
}
if (!chromium) throw new Error('playwright-core not found; set PLAYWRIGHT_CORE to its directory');

const lines = [];
let failures = 0;
const check = (label, ok, detail = '') => {
  console.log(`  ${ok ? 'PASS' : 'FAIL'}  ${label}${detail ? '  ' + detail : ''}`);
  if (!ok) failures += 1;
};

const browser = await chromium.launch({
  executablePath: CHROMIUM,
  headless: true,
  args: [
    '--no-sandbox',
    '--disable-dev-shm-usage',
    '--enable-unsafe-swiftshader',
    '--use-angle=swiftshader',
    '--ignore-gpu-blocklist',
  ],
});

const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
const page = await context.newPage();
page.on('console', (m) => lines.push(`[${m.type()}] ${redact(m.text())}`));
page.on('pageerror', (e) => lines.push(`[pageerror] ${redact(e.message)}`));
page.on('requestfailed', (r) => lines.push(`[requestfailed] ${redact(r.url())} ${r.failure()?.errorText || ''}`));
page.on('response', (r) => {
  if (r.status() >= 400) lines.push(`[http ${r.status()}] ${redact(r.url())}`);
});

console.log(`== headless Chromium ${BASE}/ (token redacted) ==`);
await page.goto(`${BASE}/?token=${encodeURIComponent(TOKEN)}`, { waitUntil: 'load', timeout: 60_000 });
const finalUrl = page.url();
check('token gate redirected to cookie session', finalUrl === `${BASE}/`, redact(finalUrl));
await page.waitForSelector('canvas', { timeout: 60_000 });
await page
  .waitForFunction(() => document.getElementById('boot')?.classList.contains('gone'), null, { timeout: 30_000 })
  .catch(() => {});
await page.waitForTimeout(4000);

const fatal = await page.$('#fatal');
const canvas = await page.$('canvas');
const box = canvas ? await canvas.boundingBox() : null;
const bootGone = await page.evaluate(
  () =>
    (document.getElementById('boot')?.classList.contains('gone') ?? false) ||
    document.getElementById('boot')?.offsetParent === null,
);
const title = await page.title();
const stateText = await page.evaluate(async () => {
  const r = await fetch('api/state');
  if (!r.ok) return `HTTP ${r.status}`;
  const j = await r.json();
  return `room=${j.room} seq=${j.seq} leg=${j.state?.leg} players=${Object.keys(j.state?.hands || {}).length}`;
});

check('#fatal absent', !fatal, fatal ? redact((await fatal.textContent()).slice(0, 200)) : '');
check('canvas exists', Boolean(canvas));
check('canvas has a real size', Boolean(box && box.width > 200 && box.height > 200), box ? `${Math.round(box.width)}x${Math.round(box.height)}` : '');
check('wasm boot completed', bootGone);
check('page title', /Camel Up/.test(title), title);
console.log(`  in-page api/state: ${stateText}`);

const out = resolve(HERE, 'deployed.png');
await page.screenshot({ path: out, fullPage: false });
console.log(`  saved ${out}`);

writeFileSync(join(HERE, 'deployed.console.log'), lines.join('\n') + (lines.length ? '\n' : ''));
const errors = lines.filter((l) => /^\[(error|pageerror|requestfailed)\]/.test(l));
console.log(`  console: ${lines.length} lines, ${errors.length} errors -> verify/deployed.console.log`);
if (errors.length) console.log(errors.map((l) => '    ' + l).join('\n'));

await browser.close();
if (failures) {
  console.log('DEPLOYED BROWSER: FAIL');
  process.exit(1);
}
console.log('DEPLOYED BROWSER: PASS');
