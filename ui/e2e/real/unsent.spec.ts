// Something goes wrong while a message is written, or on its way out: the text is not lost, and nobody gets it twice.
import { randomBytes } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import type { Locator, Page } from '@playwright/test';
import { expect, test } from './app';
import { Gate } from './gate';
import { heading, protect, unlock } from './passphrase';
import { host, password, port, User, type Kind } from './servers';
import { Wire } from './wire';

const windows = (page: Page) => page.locator('[data-composer]');
const text = (at: Locator) => at.getByRole('textbox', { name: 'Message' });
async function compose(page: Page, to: string, subject: string, body: string): Promise<Locator> {
  await page.keyboard.press('c');
  const w = windows(page).last();
  await expect(w.getByRole('combobox', { name: 'To', exact: true })).toBeFocused();
  await page.keyboard.type(`${to},`);
  await w.getByRole('textbox', { name: 'Subject' }).fill(subject);
  await text(w).click();
  await page.keyboard.type(body);
  return w;
}
const subjects = async (user: User, folder = 'INBOX') => (await user.messages(folder)).map((m) => m.subject).sort();
/** Where the server has the user's own copies. */
const sent = (user: User) => ({ full: 'Sent', minimal: 'INBOX.Sent', stalwart: 'Sent Items' })[user.kind];
const go = (page: Page, hash: string) => page.evaluate((hash) => { location.hash = hash; }, hash);

/** Everything that this user's program says goes through lines that can break. */
async function onLines(kind: Kind): Promise<[User, Wire[]]> {
  const user = new User(kind);
  const wires = [await Wire.to(user.incomingPort)];
  user.wires.incoming = wires[0]!;
  if (kind !== 'stalwart') {
    wires.push(await Wire.to(port('SUBMISSIONS')));
    user.wires.outgoing = wires[1]!;
  }
  return [user, wires];
}

for (const kind of ['full', 'minimal', 'stalwart'] satisfies Kind[]) {
  test(`${kind}: what is written without a network goes out once, when it is back`, async ({ app }) => {
    const { page } = app;
    const [[me, wires], you] = [await onLines(kind), new User('full')];
    await app.add(me, { undo_send_secs: 0 });
    // A server that cannot tell what is new is asked every 20 s if somebody is there.
    await page.mouse.move(700, 400);
    for (const wire of wires) await wire.down();
    await expect(page.locator('.line[role=status]')).toContainText('Offline', { timeout: 30_000 });
    for (const subject of ['First', 'Second']) {
      await compose(page, you.name, subject, `This is the ${subject.toLowerCase()} one.`);
      await page.keyboard.press('Control+Enter');
      await expect(windows(page)).toHaveCount(0);
    }
    await go(page, '#/outbox');
    await expect(page.getByRole('row')).toHaveCount(2);
    await app.row('First').click();
    await expect(page.getByText('Not sent yet. It goes out as soon as there is a connection.')).toBeVisible();
    // The program ends before the network is back.
    await app.end();
    await app.start();
    for (const wire of wires) await wire.up();
    await app.happens('wake');
    await expect.poll(() => subjects(you), { timeout: 20_000 }).toEqual(['First', 'Second']);
    await expect.poll(() => subjects(me, sent(me)), { timeout: 20_000 }).toEqual(['First', 'Second']);
    await expect.poll(async () => (await app.call('outbox.list', {})).length).toBe(0);
    expect(await subjects(you)).toEqual(['First', 'Second']);
  });
}

test('a message that waits for the network can still be changed', async ({ app }) => {
  const { page } = app;
  const [[me, wires], you] = [await onLines('full'), new User('full')];
  await app.add(me, { undo_send_secs: 0 });
  for (const wire of wires) await wire.down();
  await expect(page.locator('.line[role=status]')).toContainText('Offline');
  await compose(page, you.name, 'Meeting at nine', 'By the pier.');
  await page.keyboard.press('Control+Enter');
  await expect(windows(page)).toHaveCount(0);
  await go(page, '#/outbox');
  await app.row('Meeting at nine').click();
  await expect(page.locator('.toast')).toHaveCount(0);
  await page.getByRole('button', { name: 'Try now' }).click();
  await expect(page.locator('.toast')).toContainText('goes out as soon as there is a connection');
  await page.getByRole('button', { name: 'Edit' }).click();
  await expect(text(windows(page))).toContainText('By the pier.');
  await expect(page).toHaveURL(/#\/outbox$/);
  await windows(page).getByRole('textbox', { name: 'Subject' }).fill('Meeting at ten');
  await page.keyboard.press('Control+Enter');
  await expect(windows(page)).toHaveCount(0);
  for (const wire of wires) await wire.up();
  await app.happens('wake');
  await expect.poll(() => subjects(you), { timeout: 20_000 }).toEqual(['Meeting at ten']);
});

test('if only the server for sending refuses the password, the message says so and leads to where it can be entered', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  const outgoing = await Gate.to(port('SMTP'), 'the old one');
  try {
    const config = { ...me.config, outgoing: { protocol: 'smtp', server: { host, port: outgoing.port, tls: 'none', username: me.name, auth: 'plain' } } } as const;
    outgoing.change(password);
    await app.add(me, { undo_send_secs: 0 }, { config });
    outgoing.change('the new one');
    await compose(page, you.name, 'Harbour chart', 'It is attached to the wall.');
    await page.keyboard.press('Control+Enter');
    await page.locator('.toast').getByRole('button', { name: 'Open' }).click();
    await expect(page.getByText('Not sent yet. The server did not accept the user name or password. It goes out as soon as that is put right.')).toBeVisible();
    await page.getByRole('button', { name: 'Fix' }).click();
    // The one for receiving is still good, so this is about the other one.
    const ask = page.getByRole('dialog', { name: `Password for ${me.name}` });
    await ask.getByLabel('Password', { exact: true }).fill(password);
    await page.keyboard.press('Enter');
    await expect(ask.getByLabel(/for sending/)).toBeFocused();
    await page.keyboard.type('the new one');
    await page.keyboard.press('Enter');
    await expect(ask).toHaveCount(0);
    // Nobody has to press anything else.
    await expect.poll(() => subjects(you), { timeout: 15_000 }).toEqual(['Harbour chart']);
    await expect(page.locator('main')).toContainText('Up to date');
  } finally {
    outgoing.close();
  }
});

test('a message that may have arrived is not sent again without being asked', async ({ app }) => {
  const { page } = app;
  const [[me, wires], you] = [await onLines('full'), new User('full')];
  await app.add(me, { undo_send_secs: 0 });
  const w = await compose(page, you.name, 'Harbour chart', 'See the chart.');
  const file = join(app.data, 'chart.bin');
  // Small enough to go in one piece. The end of a larger one is held back until the server has the rest.
  writeFileSync(file, randomBytes(30_000));
  await page.evaluate((file) => (window as unknown as { bridge: { picks: string[][] } }).bridge.picks.push([file]), file);
  await w.getByRole('button', { name: 'Attach files' }).click();
  await expect(w.getByRole('button', { name: 'Remove chart.bin' })).toBeVisible();
  // The server has all of it, and nobody hears it say so.
  wires[1]!.breakAfter = 20_000;
  await page.keyboard.press('Control+Enter');
  await expect.poll(async () => (await app.call('outbox.list', {})).map((o) => o.state), { timeout: 15_000 }).toEqual(['uncertain']);
  await expect(page.locator('.toast')).toHaveText(/^“Harbour chart” may not have been sent\. The connection broke before the server confirmed it\./);
  await go(page, '#/outbox');
  await app.row('Harbour chart').click();
  await expect(page.getByText('Perhaps not sent.')).toBeVisible();
  await expect(page.locator('.toast')).toHaveCount(0);
  await expect.poll(() => subjects(you)).toEqual(['Harbour chart']);
  await app.happens('wake');
  await page.getByRole('button', { name: 'It did arrive' }).click();
  await expect.poll(() => subjects(me, 'Sent'), { timeout: 15_000 }).toEqual(['Harbour chart']);
  await expect(page.getByText('Perhaps not sent.')).toHaveCount(0);
  expect(await subjects(you)).toEqual(['Harbour chart']);
});

test('what is being written when the mail is locked is there again after unlocking', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  await app.add(me);
  await protect(app);
  await compose(page, you.name, 'Half a letter', 'Dear all, as you know');
  // Without a moment for saving in between.
  await page.keyboard.type(' by now');
  await page.keyboard.press('Control+l');
  await expect(heading(page, 'Your mail is locked')).toBeVisible();
  expect(await page.content()).not.toContain('Half a letter');
  await unlock(page);
  await expect(windows(page)).toHaveCount(1);
  await expect(text(windows(page))).toContainText('Dear all, as you know by now');
  await expect(windows(page).getByRole('textbox', { name: 'Subject' })).toHaveValue('Half a letter');
});

test('what was sent just before the mail is locked goes out nevertheless', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  await app.add(me, { undo_send_secs: 5 });
  await protect(app);
  await compose(page, you.name, 'On the way out', 'The key is under the mat.');
  await page.keyboard.press('Control+Enter');
  await page.keyboard.press('Control+l');
  await expect(heading(page, 'Your mail is locked')).toBeVisible();
  await expect.poll(() => subjects(you), { timeout: 20_000 }).toEqual(['On the way out']);
  await unlock(page);
  await go(page, '#/sent');
  await expect(app.row('On the way out')).toBeVisible({ timeout: 15_000 });
});

test('killed right after Send, the message goes out after the next start, once', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  await app.add(me, { undo_send_secs: 5 });
  await compose(page, you.name, 'In a hurry', 'Off to the station.');
  await page.keyboard.press('Control+Enter');
  await expect(windows(page)).toHaveCount(0);
  await app.end('SIGKILL');
  expect(await subjects(you)).toEqual([]);
  await app.start();
  await expect.poll(() => subjects(you), { timeout: 20_000 }).toEqual(['In a hurry']);
  await expect.poll(() => subjects(me, 'Sent'), { timeout: 20_000 }).toEqual(['In a hurry']);
  expect(await subjects(you)).toEqual(['In a hurry']);
});

test('on a full disk nothing that was typed is lost', async ({ app }) => {
  test.skip(process.getuid?.() !== 0, 'only the administrator can make a small disk');
  const { page } = app;
  const [me, you] = [new User('full'), new User('full')];
  await app.end();
  await app.startOnADiskOf(16);
  await app.add(me);
  const w = await compose(page, you.name, 'A long letter', 'Dear all,');
  await expect(w.getByText('Saved', { exact: true })).toBeVisible();
  app.fillDisk(true);
  // The files of the database have some room left, and more than that arrives.
  for (let i = 0; i < 40; i++) await me.deliver({ subject: `Harbour dues ${i}`, text: randomBytes(15_000).toString('base64') });
  await expect(page.locator('.line[role=status]')).toContainText('The disk is full.');
  await text(w).click();
  await page.keyboard.press('Control+End');
  await page.keyboard.type(' this is about the harbour.');
  await expect(w.getByText(/disk is full/i).first()).toBeVisible({ timeout: 15_000 });
  // It is only in this window, so the window stays.
  await w.getByRole('button', { name: 'Save and close' }).click();
  await expect(w.getByRole('button', { name: 'Try again' })).toBeVisible();
  await expect(text(w)).toContainText('Dear all, this is about the harbour.');
  app.fillDisk(false);
  // Nobody has to do anything.
  await expect(w.getByText(/^Saved/)).toBeVisible({ timeout: 25_000 });
  await w.getByRole('button', { name: 'Save and close' }).click();
  await expect(windows(page)).toHaveCount(0);
  await go(page, '#/drafts');
  await app.row('A long letter').click();
  await expect(text(windows(page))).toContainText('Dear all, this is about the harbour.');
});
