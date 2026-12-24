// Letters that were signed and encrypted with other programs, and the keys for them, which come later than the letters.
import type { Page } from '@playwright/test';
import { expect, test } from './app';
import { Certified, GnuPG, textPart } from './keys';
import { User } from './servers';

const words = (page: Page) => page.locator('article iframe').last().contentFrame().locator('body');
const mark = (page: Page, text: string) => page.locator('article header').last().getByText(text, { exact: true });
/** `body` begins with its own `Content-Type`. */
const letter = (subject: string, body: string) =>
  `From: Ines Carvalho <ines@example.org>\nSubject: ${subject}\nDate: ${new Date().toUTCString().replace('GMT', '+0000')}\nMessage-ID: <${Math.random().toString(36).slice(2)}@example.org>\nMIME-Version: 1.0\n${body}`;
const importKey = async (page: Page) => {
  await page.evaluate(() => { location.hash = '#/settings/security'; });
  await page.getByRole('button', { name: 'Import a key' }).click();
};

test.describe('OpenPGP, from GnuPG', () => {
  let ines: GnuPG;
  let fingerprint: string;
  const sender = 'Ines Carvalho <ines@example.org>';
  test.beforeEach(() => { ines = new GnuPG(); fingerprint = ines.key(sender); });
  test.afterEach(() => ines.close());

  test('a signature is worth as much as is known about its key', async ({ app }) => {
    const { page } = app;
    const user = new User();
    const signed = ines.signed(textPart('The tide turns at noon.'), sender);
    await user.deliver(letter('Signed', signed));
    // One word is another one, and the signature is the old one.
    await user.deliver(letter('Tampered with', signed.replace(Buffer.from('The tide turns at noon.').toString('base64'), Buffer.from('The tide turns at five.').toString('base64'))));
    await app.add(user);
    await app.row('Signed').click();
    await expect(words(page)).toHaveText('The tide turns at noon.');
    await expect(mark(page, 'Signature not verified')).toBeVisible();
    // The letter stays open meanwhile, and says what is true now.
    await app.call('keys.import', { text: ines.public(sender), path: null, password: null });
    await expect(mark(page, 'Signed')).toBeVisible();
    await app.call('keys.set_trust', { fingerprint, trust: 'verified' });
    await expect(mark(page, 'Signature verified')).toBeVisible();

    await page.keyboard.press('u');
    await app.row('Tampered with').click();
    await expect(mark(page, 'Signature does not match')).toBeVisible();
  });

  test('a letter is opened as soon as its key is here, and its real subject shows', async ({ app }) => {
    const { page } = app;
    const user = new User();
    // The same key as on the computer where it was made.
    const mine = `Rosa <${user.name}>`;
    ines.key(mine);
    const inner = textPart('Dig under the third pot.', ['Subject: Where the key is']).replace('Content-Type: text/plain; charset=utf-8', 'Content-Type: text/plain; charset=utf-8; protected-headers="v1"');
    await user.deliver(letter('...', ines.encrypted(inner, [user.name], sender)));
    await app.add(user);
    await app.row('Encrypted message').click();
    await expect(page.getByText('This message cannot be decrypted.')).toBeVisible();
    await expect(page.getByRole('heading', { level: 1, name: 'Encrypted message' })).toBeVisible();
    await page.getByRole('button', { name: 'Manage keys' }).click();
    await page.getByRole('button', { name: 'Import a key' }).click();
    const dialog = page.getByRole('dialog', { name: 'Import a key' });
    await dialog.getByLabel('Key as text').fill(ines.secret(user.name));
    await dialog.getByRole('button', { name: 'Import', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await page.goBack();
    await expect(words(page)).toHaveText('Dig under the third pot.');
    await expect(mark(page, 'Encrypted')).toBeVisible();
    await expect(page.getByRole('heading', { level: 1, name: 'Where the key is' })).toBeVisible();
    // The server still knows nothing of it.
    expect((await user.messages())[0]!.raw).not.toContain('Where the key is');

    // From now on a list says what such a letter is about, before anybody has opened it, and finds it.
    await page.keyboard.press('u');
    await expect(app.row('Where the key is')).toBeVisible();
    const later = inner.replace('Where the key is', 'Where the spade is');
    await user.deliver(letter('...', ines.encrypted(later, [user.name], sender)));
    await expect(app.row('Where the spade is')).toBeVisible();
    await expect(app.row('Encrypted message')).toHaveCount(0);
    await page.getByRole('combobox', { name: 'Search mail' }).fill('spade');
    await page.keyboard.press('Enter');
    await expect(app.row('Where the spade is')).toBeVisible();
    await expect(app.row('Where the key is')).toHaveCount(0);
  });
});

test('S/MIME, from OpenSSL: signed by an authority of their own, and encrypted for a certificate from a file', async ({ app }) => {
  const { page } = app;
  const user = new User();
  const [ines, me] = [new Certified('Ines Carvalho', 'ines@example.org'), new Certified('Rosa', user.name)];
  try {
    await user.deliver(letter('Signed', ines.signed(textPart('The tide turns at noon.'))));
    await user.deliver(letter('Sealed', Certified.encrypted(textPart('Dig under the third pot.'), me)));
    await app.add(user);
    await app.row('Signed').click();
    await expect(words(page)).toHaveText('The tide turns at noon.');
    // It brings its certificate along, but nobody here knows who has given it out.
    await expect(mark(page, 'Signed')).toBeVisible();

    await page.keyboard.press('u');
    await app.row('Sealed').click();
    await expect(page.getByText('This message cannot be decrypted.')).toBeVisible();
    const file = me.p12('a word');
    await page.evaluate((path) => void (window as unknown as { bridge: { picks: string[][] } }).bridge.picks.push([path]), file);
    await importKey(page);
    const dialog = page.getByRole('dialog', { name: 'Import a key' });
    await dialog.getByRole('button', { name: 'Choose a file' }).click();
    await dialog.getByRole('button', { name: 'Import', exact: true }).click();
    await dialog.getByLabel('Password of the key').fill('a word');
    await dialog.getByRole('button', { name: 'Import', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await page.goBack();
    await expect(words(page)).toHaveText('Dig under the third pot.');
    await expect(mark(page, 'Encrypted')).toBeVisible();
  } finally {
    ines.close();
    me.close();
  }
});
