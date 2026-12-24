// Long lists: getting around in them, selecting a part of them or everything, and where the keyboard is after that.
import { expect, test, type App } from './app';
import { button, found, listed, marks, toast } from './places';
import { User } from './servers';

const MINUTE = 60_000;
/** Letters that came in one every minute, the last one a minute ago: `Letter 1` is on top of the list. */
async function filled(count: number, subject = (n: number) => `Letter ${n}`): Promise<User> {
  const user = new User('full', 'list');
  await user.elsewhere(async (d) => {
    for (let n = count; n > 0; n--) await d.put('INBOX', { subject: subject(n), text: `Number ${n}` }, new Date(Date.now() - n * MINUTE));
  });
  return user;
}
const box = (app: App, subject: string) => app.page.getByRole('row').filter({ has: app.page.getByText(subject, { exact: true }) }).getByRole('checkbox', { name: 'Select' });
const selected = (app: App, count: number) => expect(app.page.getByRole('toolbar', { name: 'Conversations' })).toContainText(`${count} selected`);
const current = (app: App) => app.page.locator('.row.current .subject');

test('a range with the shift key, and all of a list with hundreds of conversations', async ({ app }) => {
  const { page } = app;
  const user = await filled(230);
  await app.add(user);
  await expect(page.getByRole('toolbar', { name: 'Conversations' })).toContainText('230 conversations');
  await box(app, 'Letter 2').click();
  await box(app, 'Letter 5').click({ modifiers: ['Shift'] });
  await selected(app, 4);
  await box(app, 'Letter 3').click();
  await selected(app, 3);
  await page.keyboard.press('e');
  await expect.poll(async () => (await found(user, 'archive')).sort()).toEqual(['Letter 2', 'Letter 4', 'Letter 5']);
  await expect(page.getByRole('toolbar', { name: 'Conversations' })).toContainText('227 conversations');

  // Everything on the page, and then what is not on it as well.
  await page.getByRole('checkbox', { name: 'Select all' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'conversations selected' })).toBeVisible();
  await button(page, 'Select all 227 in Primary').click();
  await expect(page.getByText('All 227 conversations in Primary are selected.')).toBeVisible();
  // It came in after that, so nobody has seen it and it is not meant.
  await user.deliver({ subject: 'Just now' });
  await expect(app.row('Just now')).toBeVisible();
  await page.keyboard.press('e');
  await expect.poll(() => listed(page)).toEqual(['Just now']);
  await expect.poll(async () => (await found(user, 'archive')).length, { timeout: 20_000 }).toBe(230);
  expect(await found(user, 'inbox')).toEqual(['Just now']);
  await page.keyboard.press('z');
  await expect(page.getByRole('toolbar', { name: 'Conversations' })).toContainText('228 conversations');
  await expect.poll(async () => (await found(user, 'inbox')).length, { timeout: 20_000 }).toBe(228);
  expect(await found(user, 'archive')).toEqual(['Letter 2', 'Letter 4', 'Letter 5']);
});

test('mail that is written badly, or to deceive, has a row like any other', async ({ app }) => {
  const { page } = app;
  const user = new User('full', 'list');
  let n = 0;
  const letter = (...header: string[]) => user.deliver(`${header.join('\n')}\nMessage-ID: <odd${++n}.${Date.now()}@example.org>\nContent-Type: text/plain; charset=utf-8\n\nNumber ${n}\n`);
  await letter('Subject: From nobody');
  await letter('From: anna@example.org');
  await letter('From: "\u202egnp.exe" <a@example.org>', 'Subject: The bill \u202efdp.exe');
  await letter('From: "<b>Bold</b>" <b@example.org>', 'Subject: <img src=x onerror=alert(1)> &amp; {{x}}');
  await letter('From: c@example.org', `Subject: Long${' and long'.repeat(10_000)}`);
  await letter('From: d@example.org', 'Subject: From the future', 'Date: Fri, 01 Jan 2099 10:00:00 +0000');
  // "Dinner on Friday" in letters that this server does not know.
  const hebrew = Buffer.from([0xe0, 0xf8, 0xe5, 0xe7, 0xfa, 0x20, 0xf2, 0xf8, 0xe1, 0x20, 0xe1, 0xe9, 0xe5, 0xed, 0x20, 0xf9, 0xe9, 0xf9, 0xe9]).toString('base64');
  await user.deliver(`From: noa@example.org\nSubject: Invitation\nMessage-ID: <odd.${Date.now()}@example.org>\nMIME-Version: 1.0\nContent-Type: text/plain; charset=ISO-8859-8-I\nContent-Transfer-Encoding: base64\n\n${hebrew}\n`);
  await app.add(user);
  await expect(app.row('From nobody')).toContainText('Unknown sender');
  await expect(app.row('Number 2')).toContainText('(no subject)');
  // Nothing turns the direction of the text around, and nothing is taken for more than text.
  await expect(page.getByRole('row').filter({ hasText: 'The bill' })).toContainText(/gnp\.exe.*The bill fdp\.exe/s);
  await expect(app.row('<img src=x onerror=alert(1)> &amp; {{x}}')).toContainText('<b>Bold</b>');
  await expect(app.row('Invitation')).toContainText('ארוחת ערב ביום שישי');
  // Each has its line, and the day it came, whatever it says itself.
  const rows = page.locator('.row');
  await expect(rows).toHaveCount(7);
  await expect(rows.first()).toContainText('From the future');
  expect(new Set(await rows.evaluateAll((all) => all.map((r) => r.clientHeight))).size).toBe(1);
  await expect(rows.first().getByText(/^\d\d:\d\d$/)).toBeVisible();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
});

test('all that a search finds is dealt with at once, and nothing else', async ({ app }) => {
  const { page } = app;
  const user = await filled(150, (n) => (n % 5 ? `Invoice ${n}` : `Letter ${n}`));
  await app.add(user);
  const list = page.getByRole('toolbar', { name: 'Conversations' });
  await expect(list).toContainText('150 conversations');
  await page.getByRole('combobox', { name: 'Search mail' }).fill('subject:invoice');
  await page.keyboard.press('Enter');
  await expect(list).toContainText('120 conversations');
  await page.getByRole('checkbox', { name: 'Select all' }).click();
  await page.getByRole('button', { name: /^Select all 120/ }).click();
  await page.keyboard.press('Shift+I');
  await expect.poll(async () => (await Promise.all([1, 119, 149].map((n) => marks(user, `Invoice ${n}`)))).every((m) => m.includes('\\seen'))).toBe(true);
  await page.keyboard.press('e');
  await expect.poll(async () => (await found(user, 'archive')).length).toBe(120);
  expect((await found(user, 'inbox')).filter((s) => !s.startsWith('Letter '))).toEqual([]);
  // It is still what the search finds, and stays selected. Undoing brings it back to the inbox, read as it was before that.
  await expect(list).toContainText('120 selected');
  await page.keyboard.press('z');
  await expect.poll(async () => (await found(user, 'inbox')).length).toBe(150);
  expect(await marks(user, 'Invoice 119')).toContain('\\seen');
  await page.keyboard.press('z');
  await expect.poll(() => marks(user, 'Invoice 119')).not.toContain('\\seen');
});

test('what is unread is counted the same everywhere, whoever reads or files it', async ({ app }) => {
  const { page } = app;
  const [first, second] = [new User('full', 'count'), new User('stalwart', 'count')];
  for (const subject of ['One', 'Two', 'Three']) await first.deliver({ subject });
  await first.elsewhere(async (d) => { await d.create('Work'); await d.put('Work', { subject: 'Filed' }, new Date()); });
  await second.deliver({ subject: 'Four' });
  await app.add(first);
  await app.add(second);
  const sidebar = page.getByRole('navigation', { name: 'Mailboxes' });
  const numbers = async (name: RegExp) => (await sidebar.getByRole('link', { name }).allInnerTexts()).map((t) => Number(t.split('\n')[1] ?? 0));
  /** Both inboxes together, one after the other, a folder, and the icon of the program. */
  const counts = async () => [...await numbers(/^Inbox/), ...await numbers(/^Work/), await page.evaluate(() => (window as unknown as { bridge: { badge: number } }).bridge.badge)];
  await expect.poll(counts, { timeout: 15_000 }).toEqual([4, 3, 1, 1, 4]);

  await first.elsewhere(async (d) => { await d.do('SELECT INBOX'); await d.do('STORE 2 +FLAGS (\\Seen)'); });
  await expect.poll(counts, { timeout: 15_000 }).toEqual([3, 2, 1, 1, 3]);
  await app.row('Four').hover();
  await app.row('Four').getByRole('button', { name: 'Mark as read' }).click();
  await expect.poll(counts).toEqual([2, 2, 0, 1, 2]);
  await box(app, 'Three').click();
  await page.keyboard.press('e');
  await expect.poll(counts).toEqual([1, 1, 0, 1, 1]);
  await page.keyboard.press('z');
  await expect.poll(counts).toEqual([2, 2, 0, 1, 2]);
  // In another tab it is still in the inbox, and the tab says that there is something.
  await app.row('One').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Move to' }).click();
  await page.getByRole('option', { name: 'Social tab of the inbox' }).click();
  await expect(page.getByRole('tab', { name: /^Social/ })).toContainText('1');
  await expect.poll(counts).toEqual([2, 2, 0, 1, 2]);
  await sidebar.getByRole('link', { name: /^Work/ }).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Mark all as read' }).click();
  await expect.poll(counts).toEqual([2, 2, 0, 0, 2]);
  await expect.poll(() => marks(first, 'Filed', 'Work')).toContain('\\seen');
});

test('mail goes into another tab, and takes along what its sender writes later', async ({ app }) => {
  const { page } = app;
  const user = new User('full', 'tabs');
  const from = 'Harbour News <news@harbour.example>';
  await user.deliver({ subject: 'News of today', from });
  await app.add(user);
  const tab = (name: string) => page.getByRole('tab', { name: new RegExp(`^${name}`) });
  await app.row('News of today').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Move to' }).click();
  await page.getByRole('option', { name: 'Updates tab of the inbox' }).click();
  await toast(page, 'Conversation moved to Updates').getByRole('button', { name: 'Always for this sender' }).click();
  await expect(toast(page, 'Mail from this sender goes to Updates from now on')).toBeVisible();
  await user.deliver({ subject: 'News of tomorrow', from });
  await tab('Updates').click();
  await expect.poll(() => listed(page)).toEqual(['News of today', 'News of tomorrow']);
  // Taken back, it is only about the first one again.
  await page.keyboard.press('z');
  await expect(toast(page, 'Undone')).toBeVisible();
  await user.deliver({ subject: 'News of next week', from });
  await tab('Primary').click();
  await expect.poll(() => listed(page)).toEqual(['News of next week']);
});

test('the keyboard alone gets everywhere, and goes on where it was', async ({ app }) => {
  const { page } = app;
  const user = await filled(6);
  await app.add(user);
  await expect(app.row('Letter 6')).toBeVisible();
  for (let i = 0; i < 3; i++) await page.keyboard.press('j');
  await expect(current(app)).toHaveText('Letter 3');
  // Archived from the list: the next one takes its place.
  await page.keyboard.press('e');
  await expect(app.row('Letter 3')).toHaveCount(0);
  await expect(current(app)).toHaveText('Letter 4');
  await page.keyboard.press('x');
  await page.keyboard.press('j');
  await page.keyboard.press('x');
  await selected(app, 2);
  await page.keyboard.press('s');
  await expect.poll(() => marks(user, 'Letter 4')).toContain('\\flagged');
  await expect.poll(() => marks(user, 'Letter 5')).toContain('\\flagged');
  await selected(app, 2);
  await page.keyboard.press('Escape');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('heading', { level: 1, name: 'Letter 5' })).toBeVisible();
  // Archived from inside: back to the list, at the next one.
  await page.keyboard.press('e');
  await expect(page.getByRole('heading', { level: 1, name: 'Letter 5' })).toHaveCount(0);
  await expect(current(app)).toHaveText('Letter 6');
  await page.keyboard.press('k');
  await page.keyboard.press('o');
  await expect(page.getByRole('heading', { level: 1, name: 'Letter 4' })).toBeVisible();
  // To the next one and back without the list, then away with it and on to the one below.
  await page.keyboard.press('j');
  await expect(page.getByRole('heading', { level: 1, name: 'Letter 6' })).toBeVisible();
  await page.keyboard.press('k');
  await expect(page.getByRole('heading', { level: 1, name: 'Letter 4' })).toBeVisible();
  await page.keyboard.press(']');
  await expect(page.getByRole('heading', { level: 1, name: 'Letter 6' })).toBeVisible();
  await page.keyboard.press('u');
  await expect.poll(() => listed(page)).toEqual(['Letter 1', 'Letter 2', 'Letter 6']);
  // Places have keys of their own.
  await page.keyboard.press('g');
  await page.keyboard.press('s');
  await expect.poll(() => listed(page)).toEqual(['Letter 4', 'Letter 5']);
});

for (const side of ['right', 'bottom'] as const) {
  test(`with the message ${side === 'right' ? 'beside' : 'below'} the list, both stay in step`, async ({ app }) => {
    const { page } = app;
    const user = await filled(5);
    await app.add(user, { reading_pane: side });
    await app.row('Letter 2').click();
    await expect(page.getByRole('heading', { level: 1, name: 'Letter 2' })).toBeVisible();
    await expect(app.row('Letter 1')).toBeVisible();
    await expect.poll(() => marks(user, 'Letter 2')).toContain('\\seen');
    await page.keyboard.press('j');
    await expect(page.getByRole('heading', { level: 1, name: 'Letter 3' })).toBeVisible();
    await page.keyboard.press('#');
    await expect(toast(page, 'Conversation moved to Trash')).toBeVisible();
    await expect(app.row('Letter 3')).toHaveCount(0);
    await expect(page.getByRole('heading', { level: 1, name: 'Letter 3' })).toHaveCount(0);
    await expect(current(app)).toHaveText('Letter 4');
    await expect.poll(() => found(user, 'trash')).toEqual(['Letter 3']);
  });
}
