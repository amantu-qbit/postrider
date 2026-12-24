// Pictures of the demo in chosen states, for looking at a change.
//   node scripts/shot.mjs <folder> <steps.json>          PORT=5174 by default
// Steps are objects run in order; within one step in the order of `actions` below, e.g.
//   [{"goto":"?still#/inbox"},{"key":["j","Enter"]},{"wait":300},{"shot":"open"},{"theme":"dark"},{"shot":"open-dark"}]
import { chromium } from '@playwright/test';
import { mkdirSync, readFileSync } from 'node:fs';

const [folder, stepsFile] = process.argv.slice(2);
if (!folder || !stepsFile) throw new Error('usage: node scripts/shot.mjs <folder> <steps.json>');
mkdirSync(folder, { recursive: true });
const base = `http://127.0.0.1:${process.env.PORT ?? 5174}/`;
const browser = await chromium.launch();
const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
const problems = new Set();
page.on('console', (m) => { if (m.type() === 'error' || m.type() === 'warning') problems.add(`${m.type()}: ${m.text()}`); });
page.on('pageerror', (e) => problems.add(`exception: ${e.stack}`));

const actions = {
  size: ([width, height]) => page.setViewportSize({ width, height }),
  theme: (colorScheme) => page.emulateMedia({ colorScheme }),
  goto: async (address) => { await page.goto('about:blank'); await page.goto(base + address); await page.waitForTimeout(400); },
  eval: async (code) => console.log(JSON.stringify(await page.evaluate(code)) ?? ''),
  click: (selector) => page.locator(selector).first().click({ timeout: 3000 }),
  menu: (selector) => page.locator(selector).first().click({ timeout: 3000, button: 'right' }),
  hover: (selector) => page.locator(selector).first().hover({ timeout: 3000 }),
  fill: ([selector, text]) => page.locator(selector).first().fill(text),
  type: (text) => page.keyboard.type(text),
  key: async (keys) => { for (const k of [keys].flat()) await page.keyboard.press(k); },
  wait: (ms) => page.waitForTimeout(ms),
  shot: async (name) => { await page.waitForTimeout(180); await page.screenshot({ path: `${folder}/${name}.png` }); },
};
for (const step of JSON.parse(readFileSync(stepsFile, 'utf8'))) {
  for (const [name, run] of Object.entries(actions)) {
    if (name in step) await run(step[name]).catch((e) => problems.add(`step ${JSON.stringify(step)}: ${e.message.split('\n')[0]}`));
  }
}
console.log(problems.size ? [...problems].join('\n') : 'no problems in the console');
await browser.close();
