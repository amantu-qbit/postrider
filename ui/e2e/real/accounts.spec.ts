// Accounts that are there already: several at once, one whose password has changed, other servers, and none any more.
import type { Page } from '@playwright/test';
import { expect, test } from './app';
import { Gate } from './gate';
import { host, port, User } from './servers';

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const card = (page: Page, name: string) => page.getByRole('article', { name, exact: true });
const settings = async (page: Page) => {
  await button(page, 'Accounts').click();
  await page.getByRole('menuitem', { name: 'Manage accounts' }).click();
};
/** Names of the accounts in the sidebar, from top to bottom. */
const sidebar = (page: Page) => page.getByRole('navigation').locator('.heading .name');

test('after a new password on the server the account asks for it at once, and catches up', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  const [incoming, outgoing] = [await Gate.to(port('FULL_IMAP_PLAIN'), 'the old one'), await Gate.to(port('SMTP'), 'the old one')];
  try {
    const through = (gate: Gate) => ({ host, port: gate.port, tls: 'none', username: user.name, auth: 'plain' } as const);
    await app.add(user, {}, {
      password: 'the old one',
      config: { ...user.config, incoming: { protocol: 'imap', server: through(incoming) }, outgoing: { protocol: 'smtp', server: through(outgoing) }, sieve: null },
    });
    await user.deliver({ subject: 'Before' });
    await expect(app.row('Before')).toBeVisible();
    for (const gate of [incoming, outgoing]) gate.change('the new one');
    await user.deliver({ subject: 'Meanwhile' });
    await expect(page.getByText(`Sign in to ${user.name} again`)).toBeVisible();
    await button(page, 'Fix').click();
    const ask = page.getByRole('dialog', { name: `Password for ${user.name}` });
    const password = ask.getByLabel('Password', { exact: true });
    await expect(password).toBeFocused();
    await password.fill('a guess');
    await page.keyboard.press('Enter');
    await expect(ask.getByRole('alert')).toContainText('did not accept this password');
    await password.fill('the new one');
    await page.keyboard.press('Enter');
    await expect(ask).toHaveCount(0);
    await expect(card(page, user.name)).toContainText('Up to date');
    await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).click();
    await expect(app.row('Meanwhile')).toBeVisible();
  } finally {
    incoming.close();
    outgoing.close();
  }
});

test('names, colours and the order are the user\'s, also after a restart', async ({ app }) => {
  const { page } = app;
  const [first, second] = [new User('full', 'anna'), new User('stalwart', 'ben')];
  await app.add(first);
  await app.add(second);
  await expect(sidebar(page)).toHaveText([first.name, second.name]);
  await settings(page);
  await button(page, `Details of ${first.name}`).click();
  await card(page, first.name).getByLabel('Name', { exact: true }).fill('Harbour office');
  await page.keyboard.press('Tab');
  await expect(sidebar(page)).toHaveText(['Harbour office', second.name]);
  await card(page, 'Harbour office').getByRole('radio').last().check({ force: true });
  await button(page, 'Details of Harbour office').click();
  await page.getByRole('button', { name: /^Move Harbour office/ }).focus();
  await page.keyboard.press('ArrowDown');
  await expect(sidebar(page)).toHaveText([second.name, 'Harbour office']);
  const colour = async () => (await app.call('app.bootstrap', {})).accounts.find((a) => a.name === 'Harbour office')!.color;
  const chosen = await colour();
  await app.end();
  await app.start();
  await expect(sidebar(page)).toHaveText([second.name, 'Harbour office']);
  expect(await colour()).toBe(chosen);
});

test('an account that is off keeps out of sight, and is there again with what came meanwhile', async ({ app }) => {
  const { page } = app;
  const [first, second] = [new User('full', 'anna'), new User('full', 'ben')];
  for (const user of [first, second]) {
    await user.deliver({ subject: `For ${user.name}` });
    await app.add(user);
  }
  for (const user of [first, second]) await expect(app.row(`For ${user.name}`)).toBeVisible();
  await settings(page);
  await card(page, second.name).getByRole('switch').click();
  await expect(card(page, second.name)).toContainText('Its mail is neither shown nor updated');
  await second.deliver({ subject: 'While it was off' });
  await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first().click();
  await expect(app.row(`For ${first.name}`)).toBeVisible();
  await expect(app.row(`For ${second.name}`)).toHaveCount(0);
  await expect(page.getByRole('navigation')).not.toContainText(second.name);
  await settings(page);
  await card(page, second.name).getByRole('switch').click();
  await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first().click();
  await expect(app.row(`For ${second.name}`)).toBeVisible();
  await expect(app.row('While it was off')).toBeVisible();
});

test('other servers take over, once the password is entered for them', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Through the first door' });
  await app.add(user);
  await expect(app.row('Through the first door')).toBeVisible();
  await settings(page);
  await card(page, user.name).getByRole('button', { name: 'Edit servers' }).click();
  const dialog = page.getByRole('dialog', { name: `Servers of ${user.name}` });
  const incoming = dialog.getByRole('region', { name: 'Receiving mail' });
  await expect(incoming.getByLabel('Password', { exact: true })).toHaveCount(0);
  await incoming.getByLabel('Encryption').selectOption('STARTTLS');
  await incoming.getByLabel('Port', { exact: true }).fill(String(port('FULL_IMAP')));
  await incoming.getByLabel('Password', { exact: true }).fill(user.password);
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(card(page, user.name)).toContainText(`port ${port('FULL_IMAP')}, encrypted with STARTTLS`);
  await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first().click();
  await user.deliver({ subject: 'Through the second door' });
  await expect(app.row('Through the second door')).toBeVisible();
  // It is the same mailbox, so nothing is there twice.
  await expect(page.getByRole('row').filter({ hasText: 'Through the first door' })).toHaveCount(1);
});

test('removing an account takes its mail from this computer and leaves the server alone', async ({ app }) => {
  const { page } = app;
  const [stays, goes] = [new User('full', 'anna'), new User('full', 'ben')];
  for (const user of [stays, goes]) {
    await user.deliver({ subject: `For ${user.name}`, text: 'Something only this one has: quillwort' });
    await app.add(user);
  }
  await expect(app.row(`For ${goes.name}`)).toBeVisible();
  const before = JSON.stringify([await goes.elsewhere((d) => d.folders()), await goes.messages()]);
  await settings(page);
  await button(page, `Details of ${goes.name}`).click();
  await card(page, goes.name).getByRole('button', { name: 'Remove…' }).click();
  await page.getByRole('dialog', { name: `Remove ${goes.name}?` }).getByRole('button', { name: 'Remove account' }).click();
  await expect(card(page, goes.name)).toHaveCount(0);
  await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first().click();
  await expect(app.row(`For ${stays.name}`)).toBeVisible();
  await expect(app.row(`For ${goes.name}`)).toHaveCount(0);
  await expect.poll(async () => (await app.call('app.diagnostics', {})).messages).toBe(1);
  expect(JSON.stringify([await goes.elsewhere((d) => d.folders()), await goes.messages()])).toBe(before);
  // Whoever changes his mind begins from the beginning, and gets everything again.
  await app.add(goes);
  await expect(app.row(`For ${goes.name}`)).toBeVisible();
});

test('an account that is removed while its mail still comes in leaves no row behind', async ({ app }) => {
  const { page } = app;
  const [stays, goes] = [new User('full', 'anna'), new User('full', 'ben')];
  const letter = (n: number) => ['From: Kofi Mensah <kofi@example.org>', `Subject: Letter ${n}`, `Date: ${new Date(Date.now() - n * 3_600_000).toUTCString().replace('GMT', '+0000')}`, `Message-ID: <${n}.${goes.name}>`, '', `Number ${n}.`, ''].join('\r\n');
  await goes.elsewhere(async (d) => { for (let i = 0; i < 2_000; i += 500) await d.store('INBOX', Array.from({ length: 500 }, (_, k) => letter(2_000 - i - k))); });
  await stays.deliver({ subject: `For ${stays.name}` });
  await app.add(stays);
  await app.add(goes);
  await expect(app.row('Letter 1')).toBeVisible();
  await settings(page);
  await button(page, `Details of ${goes.name}`).click();
  await card(page, goes.name).getByRole('button', { name: 'Remove…' }).click();
  await page.getByRole('dialog', { name: `Remove ${goes.name}?` }).getByRole('button', { name: 'Remove account' }).click();
  await expect(card(page, goes.name)).toHaveCount(0);
  await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first().click();
  await expect(app.row(`For ${stays.name}`)).toBeVisible();
  await expect(page.getByRole('row')).toHaveCount(1);
  await expect.poll(async () => (await app.call('app.diagnostics', {})).messages).toBe(1);
});
