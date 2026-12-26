// Drives the built program on Windows with the real mouse and keyboard, and with files from Explorer:
// node app_check.mjs PROGRAM VERSION [PROGRAM OF THE LAST RELEASE]
// With MODE=start it only sees whether the program starts and shows its documents.
// With MODE=update PROGRAM is a copy of the last release, which has to bring itself up to VERSION.
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createInterface } from 'node:readline';
import zlib from 'node:zlib';
import { chromium } from 'playwright-core';

const [program, version, lastRelease] = process.argv.slice(2);
const files = path.resolve('check-files');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const log = [];
const say = (line) => {
  console.log(line);
  log.push(line);
  fs.writeFileSync('app_check.txt', log.join('\n'));
};
let failed = 0;
setTimeout(() => {
  say('FAIL took too long');
  process.exit(1);
}, 8 * 60000).unref();
function check(name, got, want) {
  const ok = JSON.stringify(got) === JSON.stringify(want);
  if (!ok) failed++;
  say(ok ? `ok   ${name}` : `FAIL ${name}: ${JSON.stringify(got)} instead of ${JSON.stringify(want)}`);
}

// ---- Documents
function pdf(name, pages) {
  const objects = ['<</Type/Catalog/Pages 2 0 R>>', '', '<</Type/Font/Subtype/Type1/BaseFont/Helvetica-Bold>>'];
  const kids = [];
  for (let i = 1; i <= pages; i++) {
    const text = `BT /F1 60 Tf 60 700 Td (${name}) Tj 0 -90 Td (page ${i}) Tj ET`;
    objects.push(`<</Length ${text.length}>>stream\n${text}\nendstream`);
    objects.push(`<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Resources<</Font<</F1 3 0 R>>>>/Contents ${objects.length} 0 R>>`);
    kids.push(`${objects.length} 0 R`);
  }
  objects[1] = `<</Type/Pages/Count ${pages}/Kids[${kids.join(' ')}]>>`;
  let out = '%PDF-1.4\n';
  const at = objects.map((o, i) => {
    const start = out.length;
    out += `${i + 1} 0 obj\n${o}\nendobj\n`;
    return `${String(start).padStart(10, '0')} 00000 n \n`;
  });
  const xref = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${at.join('')}trailer<</Size ${objects.length + 1}/Root 1 0 R>>\nstartxref\n${xref}\n%%EOF`;
  fs.writeFileSync(path.join(files, `${name}.pdf`), out, 'latin1');
}
function png(name, width, height) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const [length, crc] = [Buffer.alloc(4), Buffer.alloc(4)];
    length.writeUInt32BE(data.length);
    crc.writeUInt32BE(zlib.crc32(body));
    return Buffer.concat([length, body, crc]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width, 0);
  head.writeUInt32BE(height, 4);
  head.set([8, 2], 8);
  const row = Buffer.concat([Buffer.from([0]), Buffer.alloc(width * 3, 90)]);
  const data = zlib.deflateSync(Buffer.concat(Array(height).fill(row)));
  const parts = [Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', head), chunk('IDAT', data), chunk('IEND', Buffer.alloc(0))];
  fs.writeFileSync(path.join(files, `${name}.png`), Buffer.concat(parts));
}
fs.mkdirSync(files, { recursive: true });
pdf('contract', 3);
pdf('long', 30);
png('photo', 800, 600);
const file = (name) => path.join(files, name);

// ---- Windows' own mouse, keyboard and clipboard
const helper = spawn(
  'powershell',
  ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(import.meta.dirname, 'input.ps1')],
  { stdio: ['pipe', 'pipe', 'inherit'] },
);
const answers = createInterface({ input: helper.stdout })[Symbol.asyncIterator]();
async function win(...command) {
  helper.stdin.write(`${command.join('\t')}\n`);
  const { value = 'error\tthe helper is gone' } = await answers.next();
  const [state, ...rest] = value.split('\t');
  if (state !== 'ok') throw new Error(`${command.join(' ')}: ${rest.join(' ')}`);
  return rest;
}
let mouse = [300, 300];
/** Moves as a hand does, in small steps. */
async function move([x, y], steps = 25) {
  const [fromX, fromY] = mouse;
  for (let i = 1; i <= steps; i++) {
    await win('move', Math.round(fromX + ((x - fromX) * i) / steps), Math.round(fromY + ((y - fromY) * i) / steps));
    await sleep(12);
  }
  mouse = [x, y];
  await sleep(120);
}
async function press(point) {
  await move(point);
  await win('down');
  await sleep(100);
}
async function release() {
  await win('up');
  await sleep(600);
}
async function click(point) {
  await press(point);
  await release();
}
const CTRL = 17;
const keys = async (...codes) => {
  await win('keys', ...codes);
  await sleep(600);
};
const windowsOf = async (process) => (await win('windows', process)).filter(Boolean).map((w) => w.split('|'));
async function waitFor(what, get, ms = 15000) {
  for (const end = Date.now() + ms; ; await sleep(200)) {
    const got = await get();
    if (got) return got;
    if (Date.now() > end) throw new Error(`no ${what} after ${ms / 1000} s`);
  }
}

// ---- The program
let page;
let browser;
let origin = [0, 0]; // Of the page on the screen
let screenHeight = 0;
let pageNames = [];
async function start(exe, ...paths) {
  spawn(path.resolve(exe), paths, {
    env: { ...process.env, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=9222' },
    stdio: 'ignore',
  });
  browser = await waitFor('program', () => chromium.connectOverCDP('http://127.0.0.1:9222').catch(() => null), 60000);
  page = await waitFor('page', () => browser.contexts()[0]?.pages()[0]);
  page.setDefaultTimeout(8000);
  page.on('pageerror', (e) => {
    failed++;
    say(`FAIL error in the page: ${e.message}`);
  });
  await page.getByRole('tab').nth(paths.length - 1).waitFor({ timeout: 30000 });
  await page.getByRole('button', { name: '나중에' }).click({ timeout: 6000 }).catch(() => {}); // Not the default viewer
  const [handle] = await waitFor('window', async () => (await windowsOf('SuperPDF')).find(([, , title]) => title));
  await win('place', handle, 0, 0, 1200, screenHeight - 60);
  await sleep(800);
  const [x, y, w, h] = (await win('client', handle)).map(Number);
  const size = await page.evaluate(() => [innerWidth, innerHeight, devicePixelRatio]);
  say(`     window at ${x},${y} ${w}x${h}, page ${size.join(' ')}`);
  origin = [x, y];
}
async function stop() {
  await browser?.close().catch(() => {});
  spawnSync('taskkill', ['/IM', 'SuperPDF.exe', '/F']);
  await sleep(2500);
}
const ask = (command) => page.evaluate((c) => window.__TAURI_INTERNALS__.invoke(c), command);
const snap = () => ask('get_snapshot');
const inFront = async () => {
  const s = await snap();
  return s.tabs.find((t) => t.id === s.activeTabId);
};
const dialogs = async () => (await windowsOf('SuperPDF')).filter(([, name]) => name === '#32770').length;
const titles = async () => (await snap()).tabs.map((t) => t.title);
const order = async (count) => (await inFront()).pages.slice(0, count).map((p) => pageNames.indexOf(p.nodeId) + 1).join(' ');
const at = async (locator, dx = 0.5, dy = 0.5) => {
  const b = await locator.boundingBox();
  return [Math.round(origin[0] + b.x + b.width * dx), Math.round(origin[1] + b.y + b.height * dy)];
};
const tab = (title) => page.getByRole('tab').filter({ hasText: title });
const thumb = (i) => page.locator(`[data-thumb-index="${i - 1}"]`);
const pane = () => page.locator('aside .overflow-y-auto');
const line = () => page.locator('.bg-ez-red.pointer-events-none.rounded-full.absolute');
const held = () => page.locator('.fixed.w-16');
const toTop = async () => {
  await pane().evaluate((e) => (e.scrollTop = 0));
  await sleep(300);
};

const sections = {
  async 'Pages in the list on the left'() {
    await click(await at(tab('long.pdf')));
    pageNames = (await inFront()).pages.map((p) => p.nodeId);
    await toTop();
    await press(await at(thumb(1)));
    await move(await at(thumb(2), 0.5, 0.7));
    check('a line shows the place, the page is held', [await line().count(), await held().count()], [1, 1]);
    await shot('drag');
    await release();
    check('page 1 behind page 2', [await order(4), await line().count(), await held().count()], ['2 1 3 4', 0, 0]);
    await keys(CTRL, 90);
    check('Ctrl+Z', await order(4), '1 2 3 4');

    await toTop();
    await press(await at(thumb(2)));
    await move(await at(thumb(1), 0.5, 0.2));
    await release();
    check('page 2 to the front', await order(4), '2 1 3 4');
    await keys(CTRL, 90);

    await toTop();
    await press(await at(thumb(1)));
    await move(await at(thumb(2), 0.5, 0.7));
    await keys(27);
    check('Esc lets go of it', await held().count(), 0);
    await release();
    check('and moves nothing', await order(4), '1 2 3 4');

    await click(await at(thumb(2)));
    await win('keydown', CTRL);
    await thumb(3).scrollIntoViewIfNeeded();
    await sleep(300);
    await click(await at(thumb(3)));
    await win('keyup', CTRL);
    await toTop();
    await press(await at(thumb(2)));
    await move(await at(thumb(1), 0.5, 0.2));
    check('two pages held', (await held().innerText()).trim(), '2');
    await release();
    check('pages 2 and 3 to the front', await order(5), '2 3 1 4 5');
    await keys(CTRL, 90);
    check('Ctrl+Z', await order(5), '1 2 3 4 5');

    await toTop();
    await click(await at(thumb(1)));
    await toTop();
    await press(await at(thumb(1)));
    const [x, bottom] = await at(pane(), 0.5, 1);
    await move([x, bottom + 25]);
    await waitFor('end of the list', () => pane().evaluate((e) => e.scrollTop + e.clientHeight >= e.scrollHeight - 1), 30000);
    await sleep(300);
    await release();
    const pages = (await order()).split(' ');
    check('held below the list: scrolls to the end', pages.slice(-3).join(' '), '29 30 1');
    await keys(CTRL, 90);

    await toTop();
    await press(await at(thumb(1)));
    await move([1300, 500]);
    await release();
    check('let go outside the window: not held any more, not moved', [await held().count(), await order(4)], [0, '1 2 3 4']);
  },

  async 'Pages in the grid'() {
    await click(await at(page.getByTitle('썸네일 그리드 보기')));
    const cell = (i) => page.locator('main .grid > div').nth(i - 1);
    await page.locator('main .overflow-auto').first().evaluate((e) => (e.scrollTop = 0));
    await sleep(500);
    await press(await at(cell(1), 0.5, 0.3));
    await move(await at(cell(3), 0.8, 0.3));
    check('a line shows the place, the page is held', [await line().count(), await held().count()], [1, 1]);
    await release();
    check('page 1 behind page 3', await order(5), '2 3 1 4 5');
    await keys(CTRL, 90);
    check('Ctrl+Z', await order(5), '1 2 3 4 5');
    await click(await at(page.getByTitle('썸네일 그리드 보기').locator('xpath=preceding-sibling::button').last()));
  },

  async 'Tabs'() {
    const before = await titles();
    await press(await at(tab(before[0])));
    await move(await at(tab(before[1]), 0.8));
    await release();
    check('first tab behind the second', await titles(), [before[1], before[0]]);
    await keys(CTRL, 90);
    check('Ctrl+Z', await titles(), before);
  },

  async 'New page'() {
    const count = (await titles()).length;
    await click(await at(page.getByTitle('새 페이지', { exact: true })));
    await sleep(1500);
    check('an empty page, no dialog', [(await titles()).length, (await inFront()).pages.length, await dialogs()], [count + 1, 0, 0]);
    await click(await at(page.locator('main').getByRole('button', { name: '파일 열기' })));
    check('a dialog with its button', await waitFor('dialog', dialogs), 1);
    await keys(27);
    await sleep(800);
    check('closed with Esc', [await dialogs(), (await inFront()).pages.length], [0, 0]);
  },

  async 'Copied in Explorer'() {
    const folder = await explorer();
    await click(await win('item', folder, 'contract').then((p) => p.map(Number)));
    await win('keydown', CTRL);
    await click(await win('item', folder, 'photo').then((p) => p.map(Number)));
    await win('keyup', CTRL);
    await keys(CTRL, 67);
    say(`     on the clipboard: ${(await win('clipboard')).join(' ')}`);
    await click(await at(page.locator('main'), 0.5, 0.25));
    await keys(CTRL, 86);
    await waitFor('pages', async () => (await inFront()).pages.length);
    await sleep(2500);
    const pasted = await inFront();
    check('a PDF of 3 pages and a picture, once each', [pasted.pages.length, pasted.savePath ?? null], [4, null]);
    await keys(CTRL, 83);
    check('Ctrl+S asks for a name', await waitFor('dialog', dialogs), 1);
    await keys(27);
    await sleep(800);
  },

  async 'A screenshot'() {
    await click(await at(page.getByTitle('새 페이지', { exact: true })));
    check('another empty page', (await inFront()).pages.length, 0);
    await win('picture');
    await click(await at(page.locator('main'), 0.5, 0.25));
    await keys(CTRL, 86);
    await waitFor('pages', async () => (await inFront()).pages.length);
    await sleep(2000);
    check('pasted once', (await inFront()).pages.length, 1);
  },

  async 'Dragged from Explorer'() {
    await click(await at(page.getByTitle('새 페이지', { exact: true })));
    const folder = await explorer();
    const all = async () => (await snap()).tabs.reduce((sum, t) => sum + t.pages.length, 0);
    const before = await all();
    const item = (await win('item', folder, 'contract')).map(Number);
    await click(item); // Both files are still selected, and would come along
    await press(item);
    await move(await at(page.locator('main'), 0.5, 0.5), 60);
    await sleep(500);
    await release();
    await waitFor('pages', async () => (await all()) > before);
    await sleep(2500);
    check('one file: 3 more pages', (await all()) - before, 3);
  },
};

/** The folder with the documents in a window of its own beside the program. */
async function explorer() {
  const find = async () => (await windowsOf('explorer')).find(([, name]) => name === 'CabinetWClass');
  if (!(await find())) spawn('explorer.exe', [files], { stdio: 'ignore' });
  const [handle] = await waitFor('folder window', find, 30000);
  await win('place', handle, 1210, 60, 680, 600);
  await waitFor('files in the folder window', () => win('item', handle, 'contract').catch(() => null), 30000);
  return handle;
}

const shot = (name) => win('shot', path.resolve(`${name}.jpg`)).catch((e) => say(`     no picture: ${e.message}`));
async function run(name, section) {
  say(name);
  try {
    await section();
  } catch (e) {
    failed++;
    say(`FAIL ${String(e.message).split('\n')[0]}`);
    if (!fs.existsSync('failure.jpg')) await shot('failure');
    await win('up').catch(() => {});
    await win('keyup', CTRL).catch(() => {});
  }
}

const powershell = (command) => spawnSync('powershell', ['-NoProfile', '-Command', command]).stdout.toString().trim();

async function updatesItself() {
  await start(program, file('contract.pdf'));
  say(`     version ${await ask('get_app_version')}`);
  await page.getByText(`v${version} 준비됨`).waitFor({ timeout: 90000 });
  say('     the new version is ready');
  await ask('quit_app').catch(() => {}); // Gone before it can answer
  await waitFor('new version', () => powershell(`(Get-Item '${path.resolve(program)}').VersionInfo.ProductVersion`) === version, 90000);
  await waitFor('end of the update', () => powershell('@(Get-Process SuperPDF_*).Count') === '0', 60000);
  await start(program, file('contract.pdf'));
  check('version after closing it', await ask('get_app_version'), version);
  check('documents', await titles(), ['contract.pdf']);
}

const { MODE } = process.env;
screenHeight = Number((await win('screen'))[0].split('x')[1]);
if (lastRelease) {
  await run('The last release, for its settings', async () => {
    await start(lastRelease, file('contract.pdf'));
    say(`     version ${await ask('get_app_version')}`);
  });
  await stop();
}
if (MODE === 'update') {
  await run('Updates itself', updatesItself);
  const updaterLog = path.join(os.tmpdir(), 'SuperPDF_Update', 'updater.log');
  if (failed && fs.existsSync(updaterLog)) say(fs.readFileSync(updaterLog, 'utf8').slice(-1500));
} else {
  await run('Start', async () => {
    await start(program, file('contract.pdf'), file('long.pdf'));
    check('version', await ask('get_app_version'), version);
    check('documents', await titles(), ['contract.pdf', 'long.pdf']);
  });
}
if (!failed && !MODE) for (const [name, section] of Object.entries(sections)) await run(name, section);
await stop();
say(failed ? `${failed} FAILED` : 'all passed');
helper.stdin.end();
process.exit(failed ? 1 : 0);
