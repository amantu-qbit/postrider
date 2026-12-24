// What stands between somebody at the computer and the mail on it: a passphrase, a keychain, and a store that may be out of reach.
import { randomBytes } from 'node:crypto';
import { chmodSync, closeSync, existsSync, openSync, readdirSync, rmSync, statSync, writeSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from './app';
import { heading, LONG, PASSPHRASE, protect, unlock } from './passphrase';
import { User } from './servers';

test('locked, nothing of the mail can be seen, and it goes on arriving', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Tide tables' });
  await app.add(user);
  await protect(app);
  await expect(app.row('Tide tables')).toBeVisible();

  await page.keyboard.press('Control+l');
  await expect(heading(page, 'Your mail is locked')).toBeVisible();
  expect(await page.content()).not.toContain('Tide tables');
  await expect(app.call('threads.list', { view: { type: 'all', account_id: null }, offset: 0, limit: 10 })).rejects.toThrow('locked');
  await user.deliver({ subject: 'Harbour dues' });

  await unlock(page, 'copper kettle on the south shore');
  await expect(page.getByText('That is not the passphrase. Try again.')).toBeVisible();
  await expect(page.getByLabel('Passphrase')).toBeFocused();
  await unlock(page);
  await expect(app.row('Harbour dues')).toBeVisible();
  await expect(app.row('Tide tables')).toBeVisible();
});

test('after a restart the passphrase opens it, and no other place has the key', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Tide tables' });
  await app.add(user);
  await expect(app.row('Tide tables')).toBeVisible();
  await protect(app);
  expect(existsSync(join(app.data, 'INSECURE-TEST-KEY'))).toBe(false);
  await app.end();
  await app.start();
  await expect(heading(page, 'Your mail is locked')).toBeVisible();
  await unlock(page);
  await expect(app.row('Tide tables')).toBeVisible();
});

test('without a keychain a passphrase is chosen first', async ({ app }) => {
  const { page } = app;
  await app.end();
  // As if it had never been started.
  rmSync(app.data, { recursive: true });
  await app.start({ keychain: 'missing' });
  await expect(heading(page, 'Choose a passphrase')).toBeVisible();
  await page.getByLabel('New passphrase').fill(PASSPHRASE);
  await page.getByLabel('The same again').fill(PASSPHRASE);
  await page.getByRole('button', { name: 'Continue' }).click();
  await expect(page.getByLabel('Email address')).toBeVisible({ timeout: LONG });
  await app.end();
  await app.start({ keychain: 'missing' });
  await unlock(page);
  await expect(page.getByLabel('Email address')).toBeVisible();
});

test('a keychain that stays locked is asked again, and nothing is changed until it opens', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Tide tables' });
  await app.add(user);
  await expect(app.row('Tide tables')).toBeVisible();
  await app.end();
  await app.start({ keychain: 'broken' });
  await expect(heading(page, 'The key to your mail is missing')).toBeVisible();
  await page.getByRole('button', { name: 'Try again' }).click();
  await expect(page.getByText('The keychain still does not give out the key.')).toBeVisible();
  await app.happens('keychain', 'file');
  await page.getByRole('button', { name: 'Try again' }).click();
  await expect(app.row('Tide tables')).toBeVisible();
});

test('a damaged database is said to be damaged, and starting over brings the mail back', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Tide tables' });
  await app.add(user);
  await expect(app.row('Tide tables')).toBeVisible();
  await app.end();
  const store = join(app.data, 'store');
  const file = join(store, 'mail.db');
  const disk = openSync(file, 'r+');
  for (let at = 0; at < statSync(file).size; at += 4096) writeSync(disk, Buffer.alloc(512, 0x5a), 0, 512, at);
  closeSync(disk);
  await app.start();
  await expect(heading(page, 'The mail on this device is damaged')).toBeVisible();
  await page.getByRole('button', { name: 'Try again' }).click();
  await expect(page.getByText('The database still cannot be read.')).toBeVisible();
  await page.getByRole('button', { name: 'Start over' }).click();
  await page.getByRole('button', { name: 'Erase and start over' }).click();
  await expect(page.getByLabel('Email address')).toBeVisible();
  await app.add(user);
  await expect(app.row('Tide tables')).toBeVisible();
});

test('what another Postrider is using is left alone until it is gone', async ({ app, page, context }) => {
  const user = new User('full');
  await user.deliver({ subject: 'Tide tables' });
  await app.add(user);
  await expect(app.row('Tide tables')).toBeVisible();
  const other = await app.another(await context.newPage());
  await expect(heading(other.page, 'Postrider could not start')).toBeVisible();
  await expect(other.page.getByText(/already|another/i)).toBeVisible();
  // The first one does not notice.
  await user.deliver({ subject: 'Harbour dues' });
  await expect(app.row('Harbour dues')).toBeVisible();
  await app.end();
  await other.page.getByRole('button', { name: 'Try again' }).click();
  await expect(other.row('Harbour dues')).toBeVisible();
  await other.end();
  expect(page.isClosed()).toBe(false);
});

test('a folder that cannot be written to is said to be the problem', async ({ app }) => {
  test.skip(process.getuid?.() === 0, 'the administrator can write everywhere');
  await app.end();
  chmodSync(app.data, 0o500);
  await app.start();
  await expect(heading(app.page, 'Postrider could not start')).toBeVisible();
  chmodSync(app.data, 0o700);
});

test('files of the store that went missing do not take the rest with them', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  const chart = `--b1\nContent-Type: application/pdf\nContent-Transfer-Encoding: base64\nContent-Disposition: attachment; filename="chart.pdf"\n\n${randomBytes(200_000).toString('base64').replace(/.{76}/g, '$&\n')}\n--b1--\n`;
  await user.deliver(`From: Ines <ines@example.org>\nSubject: Tide tables\nMessage-ID: <tides@example.org>\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=b1\n\n--b1\nContent-Type: text/plain\n\nHigh water at 9:14\n${chart}`);
  await app.add(user);
  const open = async () => {
    await app.row('Tide tables').click();
    await expect(page.frameLocator('article iframe').last().getByText('High water')).toBeVisible();
    await page.evaluate((folder) => (window as unknown as { bridge: { picks: string[][] } }).bridge.picks.push([folder]), app.data);
    await page.getByRole('button', { name: 'Save chart.pdf' }).click();
    await expect(page.getByText(/^Saved chart/)).toBeVisible();
  };
  await open();
  await app.end();
  const files = join(app.data, 'store/files');
  expect(readdirSync(files).length).toBeGreaterThan(0);
  rmSync(files, { recursive: true });
  await app.start();
  await open();
});
