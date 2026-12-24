// The network goes, the power goes, the password changes: nothing gets lost, and the user is told what matters.
import { mergeTests, type Page } from '@playwright/test';
import { randomBytes } from 'node:crypto';
import { readdirSync } from 'node:fs';
import { kept, readable } from '../profile';
import { expect, test, type App } from './app';
import { port, User, type Kind } from './servers';
import { Wire } from './wire';

const OFFLINE = 'Offline. Changes are sent later.';
const line = (page: Page) => page.locator('.line[role=status]');
const text = (page: Page, words: string) => page.frameLocator('article iframe').last().getByText(words);

/** Somebody whose server can only be reached through a line that breaks. */
async function onALine(kind: Kind): Promise<[User, Wire]> {
  const user = new User(kind);
  const wire = await Wire.to(user.incomingPort);
  user.wires.incoming = wire;
  return [user, wire];
}
/** The network goes, and the program notices it. A server that cannot tell what is new is asked every 20 s if somebody is there. */
async function lose(app: App, wire: Wire): Promise<void> {
  await app.page.mouse.move(700, 400);
  await wire.down();
  await expect(line(app.page)).toContainText(OFFLINE, { timeout: 30_000 });
}
async function search(page: Page, words: string): Promise<void> {
  await page.keyboard.press('/');
  await page.keyboard.press('Control+a');
  await page.keyboard.type(words);
  await page.keyboard.press('Enter');
}

for (const kind of ['full', 'minimal', 'stalwart'] satisfies Kind[]) {
  test(`${kind}: without a network mail can be read, searched and sorted, and the server hears of it later`, async ({ app }) => {
    const { page } = app;
    const [user, wire] = await onALine(kind);
    await user.deliver({ subject: 'Lighthouse', text: 'The lamp needs a new wick.' });
    await user.deliver({ subject: 'Tide tables', text: 'High water at 9:14' });
    await user.deliver({ subject: 'Harbour dues', text: 'Paid until May' });
    await app.add(user);
    await expect(app.row('Harbour dues')).toBeVisible();
    await expect(line(page)).toContainText('Up to date');
    await lose(app, wire);

    await app.row('Tide tables').click();
    await expect(text(page, 'High water at 9:14')).toBeVisible();
    await page.keyboard.press('e');
    await expect(app.row('Tide tables')).toHaveCount(0);
    await app.row('Harbour dues').getByRole('button', { name: /star/i }).first().click();
    await search(page, 'wick');
    await expect(app.row('Lighthouse')).toBeVisible();
    await expect(app.row('Harbour dues')).toHaveCount(0);
    // What was delivered within one second is in no certain order there.
    expect((await user.messages()).map((m) => m.subject).sort()).toEqual(['Harbour dues', 'Lighthouse', 'Tide tables']);

    // The program ends before the network is back.
    await app.end();
    await app.start();
    await wire.up();
    await expect.poll(async () => (await user.messages()).map((m) => [m.subject, m.flags.includes('\\Flagged')]).sort(), { timeout: 20_000 }).toEqual([['Harbour dues', true], ['Lighthouse', false]]);
    await expect(line(page)).toContainText('Up to date');
    await expect(app.row('Tide tables')).toHaveCount(0);
  });

  test(`${kind}: a connection that has fallen silent is replaced as soon as the user asks`, async ({ app }) => {
    const [user, wire] = await onALine(kind);
    await user.deliver({ subject: 'Lighthouse' });
    await app.add(user);
    await expect(app.row('Lighthouse')).toBeVisible();
    await expect(line(app.page)).toContainText('Up to date');
    // What is open leads nowhere any more. What is new works.
    wire.forget();
    await user.deliver({ subject: 'Harbour dues' });
    await app.askNow();
    await expect(app.row('Harbour dues')).toBeVisible({ timeout: 15_000 });
  });

  test(`${kind}: after a night asleep the mail of the night is there at once`, async ({ app }) => {
    const [user, wire] = await onALine(kind);
    for (const subject of ['Lighthouse', 'Tide tables']) await user.deliver({ subject });
    await app.add(user);
    await expect(app.row('Lighthouse')).toBeVisible();
    await expect(line(app.page)).toContainText('Up to date');
    // The servers have given up on the connections, and the computer knows nothing of that.
    wire.forget();
    await user.deliver({ subject: 'Harbour dues' });
    await user.elsewhere(async (d) => {
      const { uid } = (await d.messages('INBOX')).find((m) => m.subject === 'Tide tables')!;
      for (const c of ['SELECT INBOX', `UID STORE ${uid} +FLAGS (\\Deleted)`, 'EXPUNGE']) await d.do(c);
    });
    await app.happens('wake');
    await expect(app.row('Harbour dues')).toBeVisible({ timeout: 10_000 });
    await expect(app.row('Tide tables')).toHaveCount(0);
    await expect(line(app.page)).toContainText('Up to date');
  });
}

test('of several accounts, the one without a connection is named', async ({ app }) => {
  const [near, [far, wire]] = [new User('full'), await onALine('stalwart')];
  await app.add(near);
  const account = await app.add(far);
  await expect(line(app.page)).toContainText('Up to date');
  await wire.down();
  await app.askNow();
  await expect(line(app.page)).toContainText(`${account.name} is offline. Changes are sent later.`);
  await near.deliver({ subject: 'Tide tables' });
  await expect(app.row('Tide tables')).toBeVisible();
});

test('a text that is not here says why, and comes with the network', async ({ app }) => {
  const { page } = app;
  const [user, wire] = await onALine('full');
  // Only the texts of the last thirty days are kept.
  await user.elsewhere(async (d) => {
    const raw = 'From: Kofi <kofi@example.org>\r\nSubject: Lighthouse\r\nDate: Mon, 2 Mar 2020 10:00:00 +0000\r\nMessage-ID: <old@example.org>\r\n\r\nThe lamp needs a new wick.\r\n';
    await d.append('INBOX', raw, '02-Mar-2020 10:00:00 +0000');
  });
  await app.add(user);
  await expect(app.row('Lighthouse')).toBeVisible();
  await expect(line(page)).toContainText('Up to date');
  await lose(app, wire);
  await app.row('Lighthouse').click();
  await expect(page.getByText('The text is not on this device yet. It comes as soon as the server can be reached.')).toBeVisible();
  await wire.up();
  // Nobody has to ask for it once more.
  await expect(text(page, 'The lamp needs a new wick.')).toBeVisible({ timeout: 15_000 });
});

for (const [who, instead] of [['a web page', 'page'], ['a server with a certificate of its own', port('SELF_SIGNED_IMAPS')]] as const) {
  test(`in a hotel, where ${who} answers at first, the mail comes as soon as the network is right`, async ({ app }) => {
    const [user, wire] = await onALine('full');
    await user.deliver({ subject: 'Lighthouse' });
    await app.add(user);
    await expect(app.row('Lighthouse')).toBeVisible();
    await expect(line(app.page)).toContainText('Up to date');
    wire.instead = instead;
    // The server announces its mail over a connection that is gone now. Nobody has to ask.
    wire.cut();
    await expect(line(app.page)).toContainText('the connection is not secure', { timeout: 30_000 });
    await user.deliver({ subject: 'Harbour dues' });
    // The system tells the program when the network leads to the internet.
    wire.instead = null;
    await app.happens('wake');
    await expect(app.row('Harbour dues')).toBeVisible({ timeout: 15_000 });
    await expect(line(app.page)).toContainText('Up to date');
  });
}

test('a folder that was made anew on the server keeps its mail, and one that is gone leads to the inbox', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.elsewhere(async (d) => {
    await d.do('CREATE Club');
    for (const [i, subject] of ['Lighthouse', 'Rope'].entries()) {
      const raw = `From: Kofi <kofi@example.org>\r\nSubject: ${subject}\r\nDate: Tue, 22 Dec 2026 1${i}:00:00 +0000\r\nMessage-ID: <c${i}@example.org>\r\n\r\nAbout the ${subject}.\r\n`;
      await d.append('Club', raw, `22-Dec-2026 1${i}:00:00 +0000`);
    }
  });
  await app.add(user);
  await page.getByRole('link', { name: 'Club' }).click();
  await app.row('Lighthouse').getByRole('button', { name: /star/i }).first().click();
  await expect.poll(async () => (await user.messages('Club')).map((m) => m.flags.includes('\\Flagged'))).toEqual([true, false]);
  const before = await app.call('threads.list', { view: { type: 'starred', account_id: null }, offset: 0, limit: 10 });
  // Every message gets another number, and the old ones mean nothing any more.
  await user.elsewhere(async (d) => {
    for (const step of ['RENAME Club Aside', 'CREATE Club', 'SELECT Aside', 'UID MOVE 1:* Club', 'CLOSE', 'DELETE Aside']) await d.do(step);
  });
  await app.askNow();
  await expect(line(page)).toContainText('Up to date');
  await expect(page.getByRole('row')).toHaveCount(2);
  await app.row('Lighthouse').click();
  await expect(text(page, 'About the Lighthouse.')).toBeVisible();
  const after = await app.call('threads.list', { view: { type: 'starred', account_id: null }, offset: 0, limit: 10 });
  expect(after.items.map((t) => t.id)).toEqual(before.items.map((t) => t.id));

  await user.elsewhere((d) => d.do('DELETE Club'));
  await app.askNow();
  await expect(page.getByRole('link', { name: 'Club' })).toHaveCount(0);
  await expect(page).toHaveURL(/#\/inbox$/);
});

test('with a full disk the mail stays readable, and it goes on as soon as there is room', async ({ app }) => {
  test.skip(process.getuid?.() !== 0, 'only the administrator can make a small disk');
  test.slow();
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Lighthouse', text: 'The lamp needs a new wick.' });
  await app.end();
  await app.startOnADiskOf(16);
  await app.add(user);
  await expect(app.row('Lighthouse')).toBeVisible();
  await expect(line(page)).toContainText('Up to date');
  app.fillDisk(true);
  // The files of the database have some room left, and more than that arrives.
  for (let i = 0; i < 40; i++) await user.deliver({ subject: `Harbour dues ${i}`, text: randomBytes(15_000).toString('base64') });
  await expect(line(page)).toContainText('The disk is full. Nothing new can be stored.');

  await search(page, 'subject:Lighthouse');
  await app.row('Lighthouse').click();
  await expect(text(page, 'The lamp needs a new wick.')).toBeVisible();
  await page.goBack();
  const refused = page.locator('.toast').filter({ hasText: 'The disk is full' });
  await expect(async () => {
    await page.keyboard.press('s');
    await expect(refused).toBeVisible({ timeout: 500 });
  }).toPass();
  for (let i = 0; i < 3; i++) await page.keyboard.press('s');
  await expect(refused).toHaveCount(1);

  app.fillDisk(false);
  await page.getByRole('button', { name: 'Retry' }).click();
  await expect(line(page)).toContainText('Up to date', { timeout: 30_000 });
  const shown = async () => (await app.call('threads.list', { view: { type: 'all', account_id: null }, offset: 0, limit: 1 })).total;
  await expect.poll(shown, { timeout: 20_000 }).toBe(41);
});

test('on a slow line everything the user does happens at once', async ({ app }) => {
  test.slow();
  const { page } = app;
  const [user, wire] = await onALine('full');
  for (let i = 0; i < 5; i++) await user.deliver({ subject: `Note ${i}` });
  await app.add(user);
  await expect(page.getByRole('row')).toHaveCount(5);
  await expect(line(page)).toContainText('Up to date');
  // Every answer takes four seconds.
  wire.delay = 2_000;
  await page.keyboard.press('j');
  // Those of the same second can come in any order.
  const first = (await page.getByRole('row').first().textContent())!.match(/Note \d/)![0];
  const start = Date.now();
  await page.keyboard.press('e');
  await expect(app.row(first)).toHaveCount(0);
  await page.keyboard.press('z');
  await expect(app.row(first)).toBeVisible();
  expect(Date.now() - start).toBeLessThan(4_000);
  wire.delay = 300;
  await user.deliver({ subject: 'Tide tables' });
  await expect(app.row('Tide tables')).toBeVisible({ timeout: 20_000 });
  await expect.poll(async () => (await user.messages()).length).toBe(6);
});

test('killed in the middle of the work, everything that was clicked still happens', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  for (let i = 0; i < 12; i++) await user.deliver({ subject: `Note ${i}` });
  await app.add(user);
  await expect(app.row('Note 11')).toBeVisible();
  for (let i = 0; i < 6; i++) {
    await page.keyboard.press('j');
    await page.keyboard.press('e');
  }
  await app.end('SIGKILL');
  await app.start();
  await expect(page.getByRole('row')).toHaveCount(6);
  await expect.poll(async () => (await user.messages()).length, { timeout: 20_000 }).toBe(6);
  expect((await user.messages('Archive')).length).toBe(6);
});

mergeTests(test, kept)('nothing on the disk can be read without the key', async ({ app, profile }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Kittiwake rota', text: 'The paraffin lasts until Thursday.', from: 'Kofi Mensah <kofi@example.org>' });
  await app.add(user);
  await page.getByRole('combobox', { name: 'Search mail' }).fill('paraffin');
  await page.keyboard.press('Enter');
  await app.row('Kittiwake rota').click();
  await expect(page.frameLocator('article iframe').last().getByText('until Thursday')).toBeVisible();
  const words = ['Kittiwake', 'paraffin', 'until Thursday', 'kofi@example.org', user.name, user.password];
  // While everything is open, and when everything is over.
  expect([...readable(app.data, words), ...readable(profile, words)]).toEqual([]);
  await app.end();
  await page.context().close();
  expect([...readable(app.data, words), ...readable(profile, words)]).toEqual([]);
  // Both have written something, and what the browser writes can be found this way.
  expect(readdirSync(app.data)).not.toEqual([]);
  expect(readable(profile, ['Postrider'])).not.toEqual([]);
});
