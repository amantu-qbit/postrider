// What the tests of the composer have in common: opening one, putting something in, and what became of it.
import type { Draft, SendReq } from '../src/lib/ipc/api.gen';
import type { Locator, Page } from '@playwright/test';
import { expect, row } from './demo';

export const calls = <T>(page: Page, method: string) => page.evaluate((m) => window.demo.calls.filter((c) => c.method === m).map((c) => c.params), method) as Promise<T[]>;
export const stores = (page: Page) => calls<{ draft: Draft; force: boolean }>(page, 'drafts.save');
export const saves = async (page: Page) => (await stores(page)).map((c) => c.draft);
export const sent = (page: Page) => calls<SendReq>(page, 'compose.send');

export const windows = (page: Page) => page.locator('[data-composer]');
export const text = (at: Page | Locator) => at.getByRole('textbox', { name: 'Message' });
export const subject = (at: Page | Locator) => at.getByRole('textbox', { name: 'Subject' });
export const to = (at: Page | Locator) => at.getByRole('combobox', { name: 'To', exact: true });
export const send = (at: Page | Locator) => at.getByRole('button', { name: 'Send', exact: true });
export const chips = (at: Page | Locator) => at.locator('[data-chip]');
export const toast = (page: Page) => page.locator('.stack .toast');
/** The switch for security, which says what will happen. */
export const lock = (at: Page | Locator, state: string) => at.getByRole('button', { name: `Security: ${state}`, exact: true });
/** Text of a stored draft, without its elements. */
export const words = (html: string) => html.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();

export async function compose(page: Page): Promise<Locator> {
  const before = await windows(page).count();
  await page.keyboard.press('c');
  await expect(windows(page)).toHaveCount(before + 1);
  const w = windows(page).last();
  await expect(to(w)).toBeFocused();
  return w;
}
/** Opens a conversation and answers its last message. */
export async function reply(page: Page, thread: string, key = 'r'): Promise<Locator> {
  await row(page, thread).click();
  await expect(page.locator('article iframe').last()).toBeVisible();
  await page.keyboard.press(key);
  const w = windows(page).last();
  await expect(w).toBeVisible();
  return w;
}
export interface TestFile { name: string; type: string; base64: string }
/** Files as the browser delivers them, dropped on an element. */
export async function drop(at: Locator, files: TestFile[]): Promise<void> {
  await at.evaluate((el, files) => {
    const data = new DataTransfer();
    for (const f of files) data.items.add(new File([Uint8Array.from(atob(f.base64), (c) => c.charCodeAt(0))], f.name, { type: f.type }));
    const r = el.getBoundingClientRect();
    for (const type of ['dragover', 'drop']) el.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: data, clientX: r.left + 20, clientY: r.top + 20 }));
  }, files);
}
export async function paste(at: Locator, data: Record<string, string>): Promise<void> {
  await at.evaluate((el, data) => {
    const clipboardData = new DataTransfer();
    for (const [type, value] of Object.entries(data)) clipboardData.setData(type, value);
    el.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }));
  }, data);
}
export const SCAN: TestFile = { name: 'scan.pdf', type: 'application/pdf', base64: 'A'.repeat(8_000) };
export const PIXEL = 'iVBORw0KGgoAAAANSUhEUgAAAAoAAAAKCAYAAACNMs+9AAAAFUlEQVR42mNk+M9Qz0AEYBxVSF+FABJADveWkH6oAAAAAElFTkSuQmCC';
/** From now on files stay on their way until they are let through, however slow this machine is. */
export const hold = (page: Page) => page.evaluate(() => window.demo.hold('drafts.attach'));
export const arrive = (page: Page) => page.evaluate(() => window.demo.release('drafts.attach'));

/** Closes the window, as the desktop would. The answer says whether it went. */
export async function closing(page: Page): Promise<{ done(): Promise<boolean>; open(): Promise<boolean> }> {
  const handle = await page.evaluateHandle(() => {
    const c = { gone: null as boolean | null, end: Promise.resolve(true) };
    c.end = window.demo.close().then((gone) => (c.gone = gone));
    return c;
  });
  return { done: () => handle.evaluate((c) => c.end), open: () => handle.evaluate((c) => c.gone === null) };
}
