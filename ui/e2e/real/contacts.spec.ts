// The people of the user: known from their mail, changed, deleted, blocked, and in a file for other programs.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test, type App } from './app';
import { button, listed, pick, toast } from './places';
import { User } from './servers';

const people = (app: App) => app.page.getByRole('grid', { name: 'Contacts' }).locator('.who b');
const open = (app: App) => app.page.evaluate(() => { location.hash = '#/settings/contacts'; });
const row = (app: App, name: string) => app.page.locator('.contact').filter({ hasText: name });

/** With two people whom somebody has written to years ago, with another program. */
async function correspondent(): Promise<User> {
  const user = new User('full', 'people');
  await user.elsewhere(async (d) => {
    const from = `<${user.name}>`;
    await d.put('Sent', { subject: 'The plan', from, to: 'Kofi Mensah <kofi@example.org>, <port@office.example>' }, new Date(Date.UTC(2021, 4, 3)), '\\Seen');
    await d.put('Sent', { subject: 'Another plan', from, to: '<kofi@example.org>' }, new Date(Date.UTC(2023, 4, 3)), '\\Seen');
  });
  await user.deliver({ subject: 'Offers', from: 'Shop <shop@example.com>' });
  return user;
}

test('whom the user has written to is a contact, can be changed and deleted, and comes back as it was', async ({ app }) => {
  const { page } = app;
  const user = await correspondent();
  await app.add(user);
  await expect(app.row('Offers')).toBeVisible();
  await open(app);
  await expect(people(app)).toHaveText(['Kofi Mensah', 'port@office.example']);
  await row(app, 'Kofi').click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('2 messages exchanged');
  await dialog.getByLabel('Name').fill('Kofi from the harbour');
  await dialog.getByLabel('Inbox tab for their mail').selectOption({ label: 'Forums' });
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(people(app)).toHaveText(['Kofi from the harbour', 'port@office.example']);

  await row(app, 'Kofi').click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Delete' }).click();
  await expect(people(app)).toHaveText(['port@office.example']);
  await toast(page, 'deleted from your contacts').getByRole('button', { name: 'Undo' }).click();
  await row(app, 'Kofi').click();
  await expect(dialog).toContainText('2 messages exchanged');
  await expect(dialog.getByLabel('Name')).toHaveValue('Kofi from the harbour');
  await page.keyboard.press('Escape');

  // Their mail goes where the user wants it.
  await user.deliver({ subject: 'About the plan', from: 'Kofi Mensah <kofi@example.org>' });
  await page.getByRole('navigation', { name: 'Mailboxes' }).getByRole('link', { name: /^Inbox/ }).click();
  await page.getByRole('tab', { name: /^Forums/ }).click();
  await expect.poll(() => listed(page)).toEqual(['About the plan']);
});

test('contacts leave in a file and come back from it', async ({ app }) => {
  const { page } = app;
  await app.add(await correspondent());
  await open(app);
  await button(page, 'New contact').click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Name').fill('Zoë “Zed” Müller, 株式会社');
  await dialog.getByLabel('Address').fill('zoe@example.net');
  await dialog.getByRole('button', { name: 'Save' }).click();
  const all = ['Kofi Mensah', 'port@office.example', 'Zoë “Zed” Müller, 株式会社'];
  await expect.poll(async () => (await people(app).allTextContents()).sort()).toEqual([...all].sort());

  for (const [kind, name] of [['vCard', 'contacts.vcf'], ['Table', 'contacts.csv']] as const) {
    const file = join(app.data, name);
    await pick(page, file);
    await button(page, 'Export').click();
    await page.getByRole('menuitem', { name: new RegExp(`^${kind}`) }).click();
    await expect(toast(page, `Your contacts are in ${name}`)).toBeVisible();
    expect(readFileSync(file, 'utf8')).toContain('zoe@example.net');
    await row(app, 'Zoë').click();
    await dialog.getByRole('button', { name: 'Delete' }).click();
    await expect(row(app, 'Zoë')).toHaveCount(0);
    await pick(page, file);
    await button(page, 'Import').click();
    await expect(toast(page, /added/)).toBeVisible();
    await expect(row(app, 'Zoë')).toContainText('Zoë “Zed” Müller, 株式会社');
  }
});
