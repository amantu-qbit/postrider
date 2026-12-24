// The composer, the way the stories about writing use it.
import type { Locator, Page } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, type App } from './app';

export const windows = (page: Page) => page.locator('[data-composer]');
export const field = (w: Locator, name: 'To' | 'Cc' | 'Bcc') => w.getByRole('combobox', { name, exact: true });
export const subject = (w: Locator) => w.getByRole('textbox', { name: 'Subject' });
export const text = (w: Locator) => w.getByRole('textbox', { name: 'Message' });
/** What the message says, formatted or not. */
export const says = (w: Locator, words: string | RegExp) => expect.poll(() => text(w).evaluate((e) => (e instanceof HTMLTextAreaElement ? e.value : (e as HTMLElement).innerText))).toMatch(words);
export const lock = (w: Locator, state: string) => w.getByRole('button', { name: `Security: ${state}`, exact: true });
export const toast = (page: Page) => page.locator('.stack .toast');
/** The text of the message that is open, the last one of its conversation. */
export const letter = (page: Page) => page.locator('article iframe').last().contentFrame().locator('body');

/** A new message. The key for it is a letter of the text while another one is being written. */
export async function compose(page: Page, to: string, about: string, body: string): Promise<Locator> {
  const before = await windows(page).count();
  if (before) await page.getByRole('button', { name: 'Compose' }).click();
  else await page.keyboard.press('c');
  await expect(windows(page)).toHaveCount(before + 1);
  const w = windows(page).last();
  await expect(field(w, 'To')).toBeFocused();
  await page.keyboard.type(`${to},`);
  await subject(w).fill(about);
  // Below the text is the signature, if there is one.
  await text(w).press('Control+Home');
  await page.keyboard.type(body);
  return w;
}
/** The window for the answer or the forwarded message, once it takes what is typed. */
export async function answer(page: Page, key: 'r' | 'a' | 'f'): Promise<Locator> {
  await expect(letter(page)).toBeVisible();
  await page.keyboard.press(key);
  const w = windows(page).last();
  await expect(key === 'f' ? field(w, 'To') : text(w)).toBeFocused();
  return w;
}
/** Files that somebody picks in the dialog of the system. They lie in the folder of the program, which is thrown away. */
export async function attach(app: App, w: Locator, files: Record<string, string | Buffer>): Promise<string[]> {
  const paths = Object.entries(files).map(([name, content]) => {
    const path = join(app.data, name);
    writeFileSync(path, content);
    return path;
  });
  await willPick(app, paths);
  await w.getByRole('button', { name: 'Attach files' }).click();
  for (const name of Object.keys(files)) await expect(w.getByRole('button', { name: `Remove ${name}` })).toBeVisible();
  return paths;
}
/** What the next dialog of the system returns. */
export const willPick = (app: App, paths: string[]) => app.page.evaluate((paths) => { (window as unknown as { bridge: { picks: string[][] } }).bridge.picks.push(paths); }, paths);
/** As another program would put it into the clipboard. */
export async function paste(at: Locator, data: Record<string, string>): Promise<void> {
  await at.evaluate((el, data) => {
    const clipboardData = new DataTransfer();
    for (const [type, value] of Object.entries(data)) clipboardData.setData(type, value);
    el.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }));
  }, data);
}
/** One entry of the menu behind the three dots. */
export async function option(page: Page, w: Locator, name: string | RegExp): Promise<void> {
  await w.getByRole('button', { name: 'More options' }).click();
  await page.getByRole('menuitem', { name }).or(page.getByRole('menuitemcheckbox', { name })).click();
}
/** Without the lines that servers have added on the way. They name whom it was given to, and say that to nobody else. */
export const asWritten = (raw: string) => raw.replace(/^(?:Return-Path|Delivered-To|X-Original-To|Received):.*(?:\r\n[ \t].*)*\r\n/gim, '');
