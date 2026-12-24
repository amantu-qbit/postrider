// Mail that comes in while the program is open, and the first look at a mailbox that is years old.
import type { Page } from '@playwright/test';
import type { AppEvent } from '../../src/lib/ipc/api.gen';
import { expect, test } from './app';
import { User } from './servers';

const words = (page: Page) => page.locator('article iframe').last().contentFrame().locator('body');

/** Everything the engine says from the next time on that the page is opened. */
function overhear(page: Page): AppEvent[] {
  const all: AppEvent[] = [];
  page.on('websocket', (ws) => ws.on('framereceived', ({ payload }) => void all.push(JSON.parse(payload.toString()) as AppEvent)));
  return all;
}

/** Kofi answers the only message there is. */
async function answer(user: User): Promise<void> {
  const id = /^Message-ID: (<.*>)/im.exec((await user.messages())[0]!.raw)![1]!;
  await user.deliver({ subject: 'Re: Paint', text: 'Green, like last year.', from: 'Kofi Mensah <kofi@example.org>', headers: [`In-Reply-To: ${id}`, `References: ${id}`] });
}
const question = { subject: 'Paint', text: `${'Which colour do we take for the hull?\n\n'.repeat(30)}Tell me.` };

for (const kind of ['full', 'stalwart'] as const) {
  test(`an answer shows up in the conversation that is open, leaves what is being read where it is, and is read when it was seen (${kind})`, async ({ app }) => {
    const { page } = app;
    const user = new User(kind);
    await user.deliver(question);
    await app.add(user, { mark_read_after: 0 });
    await app.row('Paint').click();
    await expect(words(page)).toContainText('Which colour');
    const place = () => page.locator('article').first().evaluate((el) => Math.round(el.getBoundingClientRect().top));
    const before = await place();
    const read = async () => (await user.messages()).map((m) => m.flags.includes('\\Seen'));
    await expect.poll(read).toEqual([true]);
    await answer(user);
    // It is further down, out of sight.
    const hint = page.getByRole('button', { name: 'New message from Kofi' });
    await expect(hint).toBeVisible();
    expect(await place()).toBe(before);
    expect(await read()).toEqual([true, false]);
    await hint.click();
    await expect(words(page)).toContainText('Green, like last year.');
    await expect(hint).toHaveCount(0);
    await expect.poll(read).toEqual([true, true]);
  });
}

test('an answer that nobody has seen yet stays in the inbox when the conversation is archived', async ({ app }) => {
  const { page } = app;
  const user = new User();
  await user.deliver(question);
  await app.add(user);
  await app.row('Paint').click();
  await expect(words(page)).toContainText('Which colour');
  await answer(user);
  await expect(page.getByRole('button', { name: 'New message from Kofi' })).toBeVisible();
  await page.keyboard.press('e');
  await expect(page.getByText('Conversation archived. The new message stays where it is')).toBeVisible();
  const at = async (folder: string) => (await user.messages(folder)).map((m) => m.subject);
  await expect.poll(() => at('Archive')).toEqual(['Paint']);
  expect(await at('INBOX')).toEqual(['Re: Paint']);
  await app.row('Paint').click();
  await expect(words(page)).toHaveText('Green, like last year.');
});

test('a notification says who has written, once, and leads to the message', async ({ app }) => {
  const { page } = app;
  const user = new User();
  const said = overhear(page);
  await user.deliver({ subject: 'Old news', text: 'From before.' });
  await app.add(user, { notifications: 'all', notification_content: true });
  await expect(app.row('Old news')).toBeVisible();
  await user.deliver({ from: 'Kofi Mensah <kofi@example.org>', subject: 'The pump', text: 'It leaks again.' });
  const notes = () => said.filter((e) => e.type === 'notify');
  await expect.poll(() => notes().length).toBe(1);
  const [note] = notes();
  expect([note!.title, note!.body]).toEqual(['Kofi Mensah', expect.stringContaining('The pump')]);
  // What the desktop does when somebody clicks on it. The user is somewhere else meanwhile.
  await page.goto(page.url().replace(/#.*/, '#/settings/general'));
  await page.evaluate((event) => fetch('/test/event', { method: 'POST', body: JSON.stringify(event) }), { type: 'open_thread', thread_id: note!.thread_id });
  await expect(page.getByRole('heading', { level: 1, name: 'The pump' })).toBeVisible();
  await expect(words(page)).toHaveText('It leaks again.');
  expect(notes()).toHaveLength(1);
});

test('of a mailbox with thousands of letters the newest are there first, and can be read while the others come', async ({ app }) => {
  const { page } = app;
  const user = new User();
  const [many, day] = [2_000, 86_400_000];
  const letters = Array.from({ length: many }, (_, i) => {
    const n = i + 1, date = new Date(Date.now() - (many - n) * day / 8).toUTCString().replace('GMT', '+0000');
    return [`From: Person ${n % 40} <person${n % 40}@example.org>`, `Subject: Letter ${n}`, `Date: ${date}`, `Message-ID: <${n}.${user.name}>`, '', `This is number ${n}.`, ''].join('\r\n');
  });
  await user.elsewhere(async (d) => { for (let i = 0; i < many; i += 500) await d.store('INBOX', letters.slice(i, i + 500)); });
  await app.add(user);
  await expect(app.row(`Letter ${many}`)).toBeVisible();
  await app.row(`Letter ${many}`).click();
  await expect(words(page)).toHaveText(`This is number ${many}.`);
  await page.keyboard.press('u');
  // Nobody is told that this were all as long as it is not.
  await expect(page.getByText(`${many.toLocaleString('en-GB')} conversations`)).toBeVisible({ timeout: 40_000 });
});
