// Mail that nobody on the way can read: to people with other programs, and back. GnuPG and OpenSSL say what is in it.
import type { Locator, Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test, type App } from './app';
import { Certified, GnuPG, textPart } from './keys';
import { header, parsed, textOf } from './parsed';
import { User } from './servers';
import { answer, asWritten, attach, compose, field, letter, lock, text, toast, willPick, windows } from './writer';
import { Web } from './web';

/** What a program that follows Autocrypt puts into its letters. */
const autocrypt = (gpg: GnuPG, address: string) =>
  `Autocrypt: addr=${address}; prefer-encrypt=mutual; keydata=${gpg.public(address).split('\n\n')[1]!.split('\n=')[0]!.replace(/\n/g, '')}`;
/** `body` begins with its own `Content-Type`. */
const from = (sender: string, subject: string, body: string, more: string[] = []) => [
  `From: ${sender}`, `Subject: ${subject}`, `Date: ${new Date().toUTCString().replace('GMT', '+0000')}`, `Message-ID: <${Math.random().toString(36).slice(2)}@example.org>`, ...more, 'MIME-Version: 1.0', body].join('\n');
/** The key that comes with every letter. */
const keyIn = (raw: string) => Buffer.from(/^Autocrypt:[^]*?keydata=([^]*?)(?=\r\n\S)/m.exec(raw)![1]!.replace(/\s/g, ''), 'base64').toString('latin1');
async function toggle(page: Page, w: Locator, name: 'Encrypt' | 'Sign'): Promise<void> {
  await w.getByRole('button', { name: /^Security: / }).click();
  await page.getByRole('switch', { name }).click();
}
const sent = (page: Page) => expect(windows(page)).toHaveCount(0);
const first = async (user: User, folder?: string) => {
  await expect.poll(async () => (await user.messages(folder)).length, { timeout: 15_000 }).toBe(1);
  return (await user.messages(folder))[0]!.raw;
};
/** Makes a key for an account, and returns what others get of it. */
async function keyFor(app: App, account: { identities: { id: number }[] }): Promise<string> {
  const { fingerprint } = await app.call('keys.generate', { identity_id: account.identities[0]!.id, expires_days: null });
  return (await app.call('keys.export', { fingerprint, private: false, password: null, path: null })).data!;
}

test.describe('with GnuPG', () => {
  let gpg: GnuPG;
  let ann: User;
  test.beforeEach(() => { gpg = new GnuPG(); ann = new User('full', 'ann'); gpg.key(`Ann <${ann.name}>`); });
  test.afterEach(() => gpg.close());

  test('the first encrypted answer makes a key, and its backup opens what was sent', async ({ app }) => {
    const { page } = app;
    const me = new User();
    await me.deliver(from(`Ann <${ann.name}>`, 'Where is the key?', textPart('I looked everywhere.'), [`To: ${me.name}`, autocrypt(gpg, ann.name)]));
    await app.add(me, { undo_send_secs: 0 });
    await app.row('Where is the key?').click();
    const w = await answer(page, 'r');
    await page.keyboard.type('Under the third pot, Grüße');
    await lock(w, 'Not encrypted').click();
    await page.getByRole('switch', { name: 'Encrypt' }).click();
    // Without this key nobody could read it ever again.
    await page.getByLabel('New passphrase').fill('correct horse battery staple');
    await page.getByLabel('The same again').fill('correct horse battery staple');
    const backup = join(app.data, 'backup.asc');
    await willPick(app, [backup]);
    await page.getByRole('button', { name: 'Save backup' }).click();
    await expect(toast(page)).toContainText('Backup of your key saved');
    await page.keyboard.press('Escape');
    await expect(lock(w, 'Encrypted and signed')).toBeVisible();
    await text(w).press('Control+Enter');
    const raw = await first(ann);
    expect(raw).not.toMatch(/third pot|Where is the key/);
    gpg.import(keyIn(raw));
    const opened = gpg.open(raw);
    expect(opened.signer).not.toBeNull();
    const inside = parsed(opened.part);
    expect(header(inside, 'Subject')).toEqual(['Re: Where is the key?']);
    expect(textOf(inside)).toMatch(/^Under the third pot, Grüße\n\nOn .*\n\n> I looked everywhere\.\n$/);
    // The copy of the sender, on another computer.
    const copy = await first(me, 'Sent');
    const elsewhere = new GnuPG('correct horse battery staple');
    try {
      elsewhere.import(readFileSync(backup, 'latin1'));
      expect(textOf(parsed(elsewhere.open(copy).part))).toContain('Under the third pot');
    } finally {
      elsewhere.close();
    }
  });

  test('the draft of a secret is one on the server, too', async ({ app }) => {
    const { page } = app;
    const me = new User();
    await keyFor(app, await app.add(me));
    await me.deliver(from(`Ann <${ann.name}>`, 'Hello', textPart('It is me.'), [`To: ${me.name}`, autocrypt(gpg, ann.name)]));
    await expect(app.row('Hello')).toBeVisible();
    const w = await compose(page, ann.name, 'Surprise party', '');
    await toggle(page, w, 'Encrypt');
    await page.keyboard.press('Escape');
    await expect(lock(w, 'Encrypted and signed')).toBeVisible();
    await text(w).press('Control+Home');
    await page.keyboard.type('On Friday, but do not tell');
    const raw = await first(me, 'Drafts');
    expect(raw).toMatch(/^Content-Type: multipart\/encrypted/m);
    expect(raw).not.toMatch(/Surprise|Friday/);
    // Here it can be found by its name, and goes on after a while.
    await w.getByRole('button', { name: 'Save and close' }).click();
    await app.end('SIGKILL');
    await app.start();
    await page.getByRole('navigation').getByRole('link', { name: /^Drafts/ }).first().click();
    await app.row('Surprise party').click();
    await expect(text(windows(page).last())).toContainText('On Friday, but do not tell');
    await expect(lock(windows(page).last(), 'Encrypted and signed')).toBeVisible();
  });

  test('what was encrypted stays so in an answer, and is not forwarded to anybody without a key', async ({ app }) => {
    const { page } = app;
    const [me, bob] = [new User(), new User('stalwart', 'bob')];
    const account = await app.add(me, { undo_send_secs: 0 });
    gpg.import(await keyFor(app, account));
    const inner = textPart('The code is 4711.', ['Subject: The safe']).replace('charset=utf-8', 'charset=utf-8; protected-headers="v1"');
    await me.deliver(from(`Ann <${ann.name}>`, '...', gpg.encrypted(inner, [me.name], ann.name), [`To: ${me.name}`, autocrypt(gpg, ann.name)]));
    await page.getByRole('row').filter({ hasText: 'Ann' }).click();
    await expect(letter(page)).toContainText('The code is 4711.');
    const w = await answer(page, 'f');
    await page.keyboard.type(`${bob.name},`);
    await expect(w.getByText(`${bob.name} has no key`)).toBeVisible();
    await text(w).press('Control+Enter');
    await expect(w.getByText('Not sent.')).toBeVisible();
    // There is no way to switch it off as long as the secret is in there.
    await expect(w.getByRole('button', { name: 'Send unencrypted' })).toHaveCount(0);
    await w.getByRole('button', { name: 'Remove the address' }).click();
    await field(w, 'To').fill(`${ann.name},`);
    await text(w).press('Control+Enter');
    await sent(page);
    const raw = await first(ann);
    expect(raw).not.toMatch(/4711|safe/);
    const opened = gpg.open(raw);
    expect(header(parsed(opened.part), 'Subject')).toEqual(['Fwd: The safe']);
    expect(opened.part).toContain('4711');
    expect(await bob.messages()).toEqual([]);
  });

  test('somebody in Bcc gets a letter that nobody else knows of, and can open it', async ({ app }) => {
    const { page } = app;
    const [me, bob] = [new User(), new User('stalwart', 'bob')];
    gpg.key(`Bob <${bob.name}>`);
    gpg.import(await keyFor(app, await app.add(me, { undo_send_secs: 0 })));
    for (const user of [ann, bob]) await me.deliver(from(user.name, `Key of ${user.name}`, textPart('.'), [`To: ${me.name}`, autocrypt(gpg, user.name)]));
    await expect(app.row(`Key of ${bob.name}`)).toBeVisible();
    await expect(app.row(`Key of ${ann.name}`)).toBeVisible();
    const w = await compose(page, ann.name, 'About the ship', 'It leaves at dawn.');
    await page.keyboard.press('Control+Shift+b');
    await page.keyboard.type(`${bob.name},`);
    await attach(app, w, { 'cargo.csv': 'rum;12' });
    await toggle(page, w, 'Encrypt');
    await page.keyboard.press('Escape');
    await expect(lock(w, 'Encrypted and signed')).toBeVisible();
    await text(w).press('Control+Enter');
    const copies = [await first(ann), await first(bob)];
    for (const raw of copies) {
      const opened = gpg.open(raw);
      // The one who gets it, and the author. Another key would say that there is somebody else.
      expect(opened.readers).toBe(2);
      expect(asWritten(raw) + opened.part).not.toContain(bob.name);
      expect(parsed(opened.part).parts.map((p) => [p.name, p.content.toString()])).toContainEqual(['cargo.csv', 'rum;12']);
    }
    expect(header(parsed(await first(me, 'Sent')), 'Bcc')).toEqual([bob.name]);
  });

  test('a key that is suddenly another one is not used before somebody has compared it', async ({ app }) => {
    const { page } = app;
    const me = new User();
    await keyFor(app, await app.add(me, { undo_send_secs: 0 }));
    await me.deliver(from(`Ann <${ann.name}>`, 'The old one', textPart('.'), [`To: ${me.name}`, autocrypt(gpg, ann.name)]));
    await expect(app.row('The old one')).toBeVisible();
    const other = new GnuPG();
    try {
      const fingerprint = other.key(`Ann <${ann.name}>`);
      await me.deliver(from(`Ann <${ann.name}>`, 'The new one', textPart('.'), [`To: ${me.name}`, autocrypt(other, ann.name)]));
      await expect(app.row('The new one')).toBeVisible();
      let w = await compose(page, ann.name, 'Which one?', 'Only for you');
      await toggle(page, w, 'Encrypt');
      await page.keyboard.press('Escape');
      await expect(w.getByText('Another key has turned up for this address.')).toBeVisible();
      await text(w).press('Control+Enter');
      expect(gpg.open(await first(ann)).part).toContain('Only for you');

      w = await compose(page, ann.name, 'And now?', 'Still only for you');
      await toggle(page, w, 'Encrypt');
      await page.keyboard.press('Escape');
      await w.getByRole('button', { name: 'Compare the keys' }).click();
      const dialog = page.locator('dialog[open]');
      await expect(dialog).toContainText(fingerprint.slice(-4));
      await dialog.getByRole('button', { name: /It is the same/ }).click();
      await page.keyboard.press('Escape');
      w = windows(page).last();
      await expect(w.getByText('Another key has turned up')).toHaveCount(0);
      await text(w).press('Control+Enter');
      await sent(page);
      await expect.poll(async () => (await ann.messages()).length, { timeout: 15_000 }).toBe(2);
      expect(other.open((await ann.messages())[1]!.raw).part).toContain('Still only for you');
    } finally {
      other.close();
    }
  });

  test('the key of somebody new comes from their provider', async ({ app }) => {
    const { page } = app;
    const web = await Web.open();
    try {
      const me = new User();
      await keyFor(app, await app.add(me, { undo_send_secs: 0, proxy: web.proxy }));
      web.pages.set(gpg.published(ann.name), Buffer.from(gpg.binary(ann.name), 'latin1'));
      const w = await compose(page, ann.name, 'We have not met', 'Nice to meet you');
      await toggle(page, w, 'Encrypt');
      await page.keyboard.press('Escape');
      // Nobody is asked without a click whose address only exists in a network of its own.
      await w.getByRole('button', { name: 'Look up the key' }).click();
      await expect(lock(w, 'Encrypted and signed')).toBeVisible();
      await text(w).press('Control+Enter');
      expect(gpg.open(await first(ann)).part).toContain('Nice to meet you');
    } finally {
      web.close();
    }
  });
});

test('with a certificate, to somebody whose program is OpenSSL, and back', async ({ app }) => {
  const { page } = app;
  const [me, ines] = [new User(), new User('full', 'ines')];
  const [mine, hers] = [new Certified('Rosa', me.name), new Certified('Ines Carvalho', ines.name)];
  try {
    await me.deliver(from(`Ines Carvalho <${ines.name}>`, 'The contract', hers.signed(textPart('Is it signed?')), [`To: ${me.name}`]));
    await app.add(me, { undo_send_secs: 0 });
    const file = mine.p12('a word');
    await page.evaluate((file) => fetch('/test/allow', { method: 'POST', body: JSON.stringify({ paths: [file] }) }), file);
    await app.call('keys.import', { text: null, path: file, password: 'a word' });
    await app.row('The contract').click();
    const w = await answer(page, 'r');
    await page.keyboard.type('Here you are.');
    await toggle(page, w, 'Encrypt');
    // It is true for this standard only.
    await expect(page.locator('.panel')).toContainText('The subject');
    await page.keyboard.press('Escape');
    await expect(lock(w, 'Encrypted and signed')).toBeVisible();
    await text(w).press('Control+Enter');
    const raw = await first(ines);
    expect(raw).not.toContain('Here you are');
    expect(raw).toMatch(/^Subject: Re: The contract/m);
    expect(textOf(parsed(hers.check(hers.open(raw), mine)))).toContain('Here you are.');
    expect(textOf(parsed(mine.check(mine.open(await first(me, 'Sent')), mine)))).toContain('Here you are.');
    await me.deliver(from(`Ines Carvalho <${ines.name}>`, 'Thank you', Certified.encrypted(textPart('It is in the safe.'), mine), [`To: ${me.name}`]));
    await page.keyboard.press('u');
    await app.row('Thank you').click();
    await expect(letter(page)).toHaveText('It is in the safe.');
  } finally {
    mine.close();
    hers.close();
  }
});

test('from one account to the other, both with keys that were made here', async ({ app }) => {
  const { page } = app;
  const [work, home] = [new User('full', 'work'), new User('stalwart', 'home')];
  await keyFor(app, await app.add(work, { undo_send_secs: 0 }));
  await keyFor(app, await app.add(home, { undo_send_secs: 0 }));
  const w = await compose(page, home.name, 'Between us', 'Nobody else reads this.');
  await toggle(page, w, 'Encrypt');
  await page.keyboard.press('Escape');
  await expect(lock(w, 'Encrypted and signed')).toBeVisible();
  await text(w).press('Control+Enter');
  expect(await first(home)).not.toMatch(/Between us|Nobody else/);
  await page.getByRole('row').filter({ hasText: work.name.split('@')[0]! }).first().click();
  await expect(letter(page)).toContainText('Nobody else reads this.');
  await expect(page.getByRole('heading', { level: 1, name: 'Between us' })).toBeVisible();
  const back = await answer(page, 'r');
  await expect(lock(back, 'Encrypted and signed')).toBeVisible();
  await page.keyboard.type('Good.');
  await page.keyboard.press('Control+Enter');
  expect(await first(work)).not.toMatch(/Between us|Good\./);
});
