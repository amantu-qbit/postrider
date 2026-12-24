// Where the servers of the testbed keep mail, and what is there.
import type { Page } from '@playwright/test';
import type { Kind, User } from './servers';

type Place = 'inbox' | 'archive' | 'trash' | 'spam' | 'sent';
/** What the servers call the usual places. */
const NAMES: Record<Kind, Record<Place, string>> = {
  full: { inbox: 'INBOX', archive: 'Archive', trash: 'Trash', spam: 'Junk', sent: 'Sent' },
  minimal: { inbox: 'INBOX', archive: 'INBOX.Archive', trash: 'INBOX.Trash', spam: 'INBOX.spam', sent: 'INBOX.Sent' },
  stalwart: { inbox: 'INBOX', archive: 'Archive', trash: 'Deleted Items', spam: 'Junk Mail', sent: 'Sent Items' },
};
/** The subjects of what the server has in one of the usual places, or in the folder of this name. */
export async function found(user: User, place: string): Promise<string[]> {
  const name = NAMES[user.kind][place as Place] ?? place;
  // One that nobody has made yet has nothing in it.
  return user.elsewhere(async (d) => ((await d.folders()).includes(name) ? (await d.messages(name)).map((m) => m.subject).sort() : []));
}
/** The flags and keywords of a message on the server, in small letters. */
export async function marks(user: User, subject: string, place = 'inbox'): Promise<string[]> {
  const all = await user.messages(NAMES[user.kind][place as Place] ?? place);
  return all.find((m) => m.subject === subject)?.flags.map((f) => f.toLowerCase()) ?? [];
}

export const toolbar = (page: Page) => page.getByRole('toolbar', { name: 'Conversations' });
export const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
export const toast = (page: Page, text: string | RegExp) => page.locator('.toast').filter({ hasText: text });
/** What the next window for choosing files returns. */
export const pick = (page: Page, ...paths: string[]) =>
  page.evaluate((paths) => { (window as unknown as { bridge: { picks: string[][] } }).bridge.picks.push(paths); }, paths);
/** The subjects on the screen, in no particular order: what arrives within a second has none. */
export const listed = async (page: Page): Promise<string[]> => (await page.locator('.row .subject').allTextContents()).map((s) => s.trim()).sort();
