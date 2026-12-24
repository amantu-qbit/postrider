// What the browser itself writes to the disk. The web view of the program has a folder of its own for that, while the
// browser of the other tests keeps everything in memory. This is the complete one, which writes down every address and
// title and the pages to restore. Each web view does that in its own way, so this only shows what the pages give away.
import { test as base } from '@playwright/test';
import { mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

/** To be merged with the tests of a folder. The browser writes the last of it when it is closed. */
export const kept = base.extend<{ profile: string }>({
  profile: async ({}, use) => {
    const folder = mkdtempSync(join(tmpdir(), 'postrider-browser-'));
    await use(folder);
    rmSync(folder, { recursive: true, force: true });
  },
  context: async ({ playwright, profile, baseURL, viewport, locale, timezoneId }, use) => {
    // This browser would ask for a dictionary and for its own accounts. Nothing it wants from elsewhere gets anywhere.
    const proxy = { server: 'http://127.0.0.1:9', bypass: '127.0.0.1' };
    const context = await playwright.chromium.launchPersistentContext(profile, { channel: 'chromium', proxy, baseURL, viewport, locale, timezoneId });
    // It would like an icon for its tab.
    await context.route('**/favicon.ico', (route) => route.fulfill({ status: 204 }));
    await use(context);
    await context.close();
  },
});

const files = (folder: string): string[] => readdirSync(folder, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(join(folder, e.name)) : e.isFile() ? [join(folder, e.name)] : []));
/** The files in which one of these words can be read, and which word that is. Browsers keep some of their texts with two bytes for each character. */
export const readable = (folder: string, words: string[]): string[] => files(folder).flatMap((file) => {
  const all = readFileSync(file);
  return words.filter((w) => all.includes(w) || all.includes(w, 0, 'utf16le')).map((w) => `${w} in ${file.slice(folder.length + 1)}`);
});
