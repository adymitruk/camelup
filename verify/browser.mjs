// Browser evidence for the acceptance run.
//
//   node verify/browser.mjs
//
// Loads http://127.0.0.1:8099/?token=<token> in headless Chromium, waits for
// the wasm board, asserts #fatal is absent and a canvas exists, saves
// verify/board-1440x900.png and verify/board-390x844.png, and writes every
// console message / page error to verify/console.log.
//
// The token is read from $CAMELUP_TOKEN_FILE (default
// ~/.hermes/credentials/camelup-token) and is redacted from every line printed.
import { createRequire } from 'node:module';
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const HERE = dirname(fileURLToPath(import.meta.url));
const BASE = process.env.BASE || 'http://127.0.0.1:8099';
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
    /* try the next one */
  }
}
if (!chromium) throw new Error('playwright-core not found; set PLAYWRIGHT_CORE to its directory');

const consoleLines = [];
let failures = 0;
const check = (label, ok, detail = '') => {
  console.log(`  ${ok ? 'PASS' : 'FAIL'}  ${label}${detail ? '  ' + detail : ''}`);
  if (!ok) failures += 1;
  return ok;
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

const shoot = async (width, height, file) => {
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 1 });
  const page = await context.newPage();
  page.on('console', (message) => consoleLines.push(`[${message.type()}] ${redact(message.text())}`));
  page.on('pageerror', (error) => consoleLines.push(`[pageerror] ${redact(error.message)}`));
  page.on('requestfailed', (request) =>
    consoleLines.push(`[requestfailed] ${redact(request.url())} ${request.failure()?.errorText || ''}`));
  page.on('response', (response) => {
    if (response.status() >= 400) {
      consoleLines.push(`[http ${response.status()}] ${redact(response.url())}`);
    }
  });

  const url = `${BASE}/?token=${encodeURIComponent(TOKEN)}`;
  await page.goto(url, { waitUntil: 'load', timeout: 60_000 });
  await page.waitForSelector('canvas', { timeout: 60_000 });
  await page
    .waitForFunction(() => document.getElementById('boot')?.classList.contains('gone'), null, { timeout: 30_000 })
    .catch(() => {});
  // Give the client time to fetch /api/state and draw the first full board.
  await page.waitForTimeout(4000);

  const fatal = await page.$('#fatal');
  const canvas = await page.$('canvas');
  const box = canvas ? await canvas.boundingBox() : null;
  const bootGone = await page.evaluate(() =>
    (document.getElementById('boot')?.classList.contains('gone') ?? false) ||
    document.getElementById('boot')?.offsetParent === null);
  const fatalText = fatal ? (await fatal.textContent())?.slice(0, 400) : '';

  console.log(`  ${width}x${height}: canvas ${box ? `${Math.round(box.width)}x${Math.round(box.height)}` : 'missing'}, bootGone=${bootGone}`);
  check(`${width}x${height} #fatal absent`, !fatal, fatalText ? redact(fatalText) : '');
  check(`${width}x${height} canvas exists`, Boolean(canvas));
  check(`${width}x${height} canvas has a real size`, Boolean(box && box.width > 200 && box.height > 200));
  check(`${width}x${height} wasm boot completed`, bootGone);

  const out = resolve(HERE, file);
  await page.screenshot({ path: out, fullPage: false });
  console.log(`  saved ${out}`);
  await context.close();
  return out;
};

console.log(`== headless Chromium ${BASE} (token redacted) ==`);
await shoot(1440, 900, 'board-1440x900.png');
await shoot(390, 844, 'board-390x844.png');
await browser.close();

writeFileSync(join(HERE, 'console.log'), consoleLines.join('\n') + (consoleLines.length ? '\n' : ''));
const errors = consoleLines.filter((line) => /^\[(error|pageerror|requestfailed)\]/.test(line));
console.log(`  console: ${consoleLines.length} lines, ${errors.length} errors -> verify/console.log`);
if (errors.length) console.log(errors.map((line) => '    ' + line).join('\n'));

if (failures) {
  console.log('BROWSER: FAIL');
  process.exit(1);
}
console.log('BROWSER: PASS');
