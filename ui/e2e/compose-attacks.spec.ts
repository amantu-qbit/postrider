// What goes wrong around writing: the window closes in the middle of it, another device was faster,
// answers come late or in another order, and somebody else's text does what it wants.
import type { Locator, Page } from '@playwright/test';
import { fileURLToPath } from 'node:url';
import { arrive, calls, chips, closing, compose, drop, hold, lock, PIXEL, paste, reply, saves, SCAN, send, sent, stores, subject, text, to, toast, windows, words } from './composer';
import { expect, open, row, test } from './demo';

test.describe.configure({ timeout: process.env.PATIENT ? 90_000 : 30_000 });

/** A message that is stored, with its number. */
async function stored(page: Page, name = 'Tide tables'): Promise<{ w: Locator; id: number }> {
  const w = await compose(page);
  await subject(w).fill(name);
  await text(w).click();
  await page.keyboard.type('Mine');
  await expect(w.getByText('Saved', { exact: true })).toBeVisible();
  return { w, id: (await saves(page)).at(-1)!.id };
}
const drafts = (page: Page) => page.getByRole('link', { name: /Drafts/ }).first().click();
const undo = (page: Page) => toast(page).getByRole('button', { name: 'Undo' });
/** Answers show their subject only when they are asked to. */
async function rename(page: Page, w: Locator, name: string): Promise<void> {
  await w.getByRole('button', { name: /^Kind of answer/ }).click();
  await page.getByRole('menuitem', { name: 'Change the subject' }).click();
  await expect(subject(w)).toBeFocused();
  await subject(w).fill(name);
}
/** An answer to an encrypted message, without the original and not encrypted. */
async function inTheOpen(page: Page): Promise<Locator> {
  const w = await reply(page, 'Contract for the archive project');
  await w.getByRole('button', { name: 'Show the original message' }).click();
  await w.getByRole('button', { name: 'Remove', exact: true }).click();
  await lock(w, 'Encrypted and signed').click();
  await page.getByRole('switch', { name: 'Encrypt' }).click();
  await page.keyboard.press('Escape');
  await expect(lock(w, 'Not encrypted')).toBeVisible();
  return w;
}

test.describe('the window closes', () => {
  test('and takes what was typed a moment ago along', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    await mail.keyboard.type('Just now');
    const end = await closing(mail);
    expect(await end.done()).toBe(true);
    expect(words((await saves(mail)).at(-1)!.html)).toBe('Just now');
  });

  test('in a conflict nobody is asked, because both versions are kept', async ({ mail }) => {
    const { w, id } = await stored(mail);
    await mail.keyboard.type(' and more');
    await mail.evaluate((id) => window.demo.draftElsewhere(id, { html: '<div>Theirs</div>' }), id);
    await expect(w.getByText('This draft was changed on another device.')).toBeVisible();
    const end = await closing(mail);
    expect(await end.done()).toBe(true);
    const last = (await stores(mail)).at(-1)!;
    expect(last.force).toBe(true);
    expect(words(last.draft.html)).toBe('Mine and more');
    const all = await mail.evaluate(async (id) => (await window.demo.ask('threads.get', { thread_id: id })).drafts.map((d) => d.html), last.draft.thread_id!);
    expect(all.map(words).sort()).toEqual(['Mine and more', 'Theirs']);
  });

  test('so does locking, and unlocking brings the message back', async ({ mail }) => {
    await open(mail, '?still&store=locked#/inbox');
    const unlock = async () => { await mail.getByLabel('Passphrase').fill('demo'); await mail.keyboard.press('Enter'); await expect(mail.getByRole('row').first()).toBeVisible(); };
    await unlock();
    const { w, id } = await stored(mail);
    await mail.keyboard.type(' and more');
    await mail.evaluate((id) => window.demo.draftElsewhere(id, { html: '<div>Theirs</div>' }), id);
    await expect(w.getByText('This draft was changed on another device.')).toBeVisible();
    await mail.keyboard.press('Control+l');
    await expect(mail.getByRole('heading', { name: 'Your mail is locked' })).toBeVisible();
    await unlock();
    await expect(text(windows(mail))).toHaveText('Mine and more');
  });

  test('but not while something cannot be stored, unless the user wants that', async ({ mail }) => {
    const { w } = await stored(mail);
    await mail.evaluate(() => window.demo.fail('drafts.save', { kind: 'storage', message: 'The disk is full' }, 20));
    await mail.keyboard.type(' and more');
    const end = await closing(mail);
    const ask = mail.getByRole('dialog', { name: 'Close and lose what you wrote?' });
    await expect(ask).toContainText('A message could not be stored. The disk is full. If you close the window now');
    // Longer than the desktop waits by itself.
    await mail.waitForTimeout(1700);
    expect(await end.open()).toBe(true);
    await ask.getByRole('button', { name: 'Keep writing' }).click();
    expect(await end.done()).toBe(false);
    await expect(text(w)).toHaveText('Mine and more');
    const again = await closing(mail);
    await ask.getByRole('button', { name: 'Close anyway' }).click();
    expect(await again.done()).toBe(true);
  });

  test('after a message that waits for its file has gone', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('With a file');
    await hold(mail);
    await drop(w, [SCAN]);
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByRole('button', { name: /Stop|Cancel/ }).or(w.getByText(/Sending/)).first()).toBeVisible();
    const end = await closing(mail);
    await expect(toast(mail)).toContainText('Closing as soon as 1 file is attached');
    await mail.waitForTimeout(1700);
    expect(await end.open()).toBe(true);
    expect(await sent(mail)).toEqual([]);
    await arrive(mail);
    expect(await end.done()).toBe(true);
    expect((await sent(mail)).map((s) => s.draft.attachments.map((a) => a.name))).toEqual([['scan.pdf']]);
  });

  test('without the file if the user does not want to wait, and says what that means', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('With a file');
    await hold(mail);
    await drop(w, [SCAN]);
    await mail.keyboard.press('Control+Enter');
    const first = await closing(mail);
    await expect(toast(mail)).toContainText('Closing as soon as 1 file is attached');
    // Once more, since nothing seems to happen.
    const second = await closing(mail);
    const ask = mail.getByRole('dialog', { name: 'Close without the file?' });
    await expect(ask).toContainText('“With a file” is not sent then. It stays in Drafts, without what is still being attached.');
    await ask.getByRole('button', { name: 'Keep waiting' }).click();
    expect(await first.open()).toBe(true);
    const third = await closing(mail);
    await ask.getByRole('button', { name: 'Close anyway' }).click();
    expect(await Promise.all([first.done(), second.done(), third.done()])).toEqual([true, true, true]);
    expect(await sent(mail)).toEqual([]);
    expect((await saves(mail)).at(-1)!.subject).toBe('With a file');
  });

  test('and stays open if waiting is called off, or the file does not arrive', async ({ mail }) => {
    const { w } = await stored(mail);
    await hold(mail);
    await drop(w, [SCAN]);
    const first = await closing(mail);
    await toast(mail).getByRole('button', { name: 'Cancel' }).click();
    expect(await first.done()).toBe(false);
    await expect(toast(mail)).toHaveCount(0);
    const second = await closing(mail);
    await expect(toast(mail)).toContainText('Closing as soon as');
    await mail.evaluate(() => { window.demo.fail('drafts.attach', { kind: 'quota', message: 'The server accepts messages up to 25 MB.' }); });
    // The one on its way was let through before that, so this is about the next one.
    await arrive(mail);
    expect(await second.done()).toBe(true);
    const third = await closing(mail);
    expect(await third.done()).toBe(true);
    await mail.evaluate(() => window.demo.slow('drafts.attach', 300));
    await drop(w, [{ ...SCAN, name: 'second.pdf' }]);
    const fourth = await closing(mail);
    expect(await fourth.done()).toBe(false);
    await expect(w.getByRole('alert').filter({ hasText: '“second.pdf” is not attached. Try again or remove it.' })).toBeVisible();
  });

  test('automatic locking waits as long as something would be lost by it', async ({ mail }) => {
    const { w, id } = await stored(mail);
    const active = () => mail.evaluate(() => window.demo.active);
    // Whoever types says so as well. This is about nobody being there.
    await mail.waitForTimeout(300);
    const before = await active();
    await mail.waitForTimeout(300);
    expect(await active()).toBe(before);
    await mail.keyboard.type(' and more');
    const typed = await active();
    await mail.evaluate((id) => window.demo.draftElsewhere(id, { html: '<div>Theirs</div>' }), id);
    await expect(w.getByText('This draft was changed on another device.')).toBeVisible();
    expect(await active()).toBeGreaterThan(typed);
  });
});

test.describe('a draft of another device', () => {
  const leave = (page: Page, name: string) => page.evaluate((name) => window.demo.draftLeft(name, '<div>Begun on the phone</div>', [{ name: 'Kofi Mensah', email: 'kofi@mensah.example' }]), name);

  test('is continued here, and replaced when it is stored', async ({ mail }) => {
    await leave(mail, 'From the phone');
    await drafts(mail);
    await row(mail, 'From the phone').click();
    const w = windows(mail);
    await expect(subject(w)).toHaveValue('From the phone');
    await expect(text(w)).toHaveText('Begun on the phone');
    await expect(chips(w)).toHaveText(['Kofi Mensah']);
    // Nothing is stored for looking at it.
    await mail.waitForTimeout(1300);
    expect(await saves(mail)).toEqual([]);
    // Once more is the same one, also after something was written.
    await text(w).click();
    await mail.keyboard.press('Control+End');
    await mail.keyboard.type(' and ended here');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    await row(mail, 'From the phone').click();
    await expect(windows(mail)).toHaveCount(1);
    await expect(mail.getByRole('row').filter({ hasText: 'From the phone' })).toHaveCount(1);
    await expect(row(mail, 'From the phone')).toContainText('ended here');
  });

  test('is deleted here, and comes back', async ({ mail }) => {
    await leave(mail, 'From the phone');
    const { w } = await stored(mail, 'From here');
    await w.getByRole('button', { name: 'Save and close' }).click();
    await drafts(mail);
    for (const name of ['From the phone', 'From here']) await row(mail, name).getByRole('checkbox').click();
    await mail.keyboard.press('#');
    await expect(toast(mail)).toContainText('2 drafts discarded');
    await expect(mail.getByRole('row').filter({ hasText: /From the phone|From here/ })).toHaveCount(0);
    await undo(mail).click();
    await expect(mail.getByRole('row').filter({ hasText: /From the phone|From here/ })).toHaveCount(2);
  });

  test('can be thrown away while it is open, which goes for the version of the other device too', async ({ mail }) => {
    await leave(mail, 'From the phone');
    await drafts(mail);
    await row(mail, 'From the phone').click();
    await expect(subject(windows(mail))).toHaveValue('From the phone');
    await windows(mail).getByRole('button', { name: 'Discard', exact: true }).click();
    await expect(windows(mail)).toHaveCount(0);
    await expect(mail.getByRole('row').filter({ hasText: 'From the phone' })).toHaveCount(0);
    await undo(mail).click();
    await expect(mail.getByRole('row').filter({ hasText: 'From the phone' })).toHaveCount(1);
  });

  test('has the same menu as the others', async ({ mail }) => {
    await leave(mail, 'Harbour chart, second proof');
    await drafts(mail);
    await row(mail, 'Harbour chart, second proof').click({ button: 'right' });
    await expect(mail.getByRole('menuitem', { name: 'Open the conversation' })).toBeVisible();
    await mail.getByRole('menuitem', { name: 'Continue writing' }).click();
    await expect(text(windows(mail))).toHaveText('Begun on the phone');
  });
});

test.describe('drafts that are open', () => {
  test('are closed when they are thrown away in the list, with what was typed last', async ({ mail }) => {
    const { w } = await stored(mail);
    await drafts(mail);
    await row(mail, 'Tide tables').getByRole('checkbox').click();
    await text(w).click();
    await mail.keyboard.press('Control+End');
    await mail.keyboard.type(' to the end');
    // The keys belong to the message, so this is the button above the list.
    await mail.getByRole('button', { name: 'Discard draft' }).click();
    await expect(windows(mail)).toHaveCount(0);
    await expect(toast(mail)).toContainText('Draft discarded');
    await undo(mail).click();
    await row(mail, 'Tide tables').click();
    await expect(text(windows(mail))).toHaveText('Mine to the end');
  });

  test('of two versions, taking the other one can be undone', async ({ mail }) => {
    const { w, id } = await stored(mail);
    await mail.keyboard.type(' and more');
    await mail.evaluate((id) => window.demo.draftElsewhere(id, { html: '<div>Theirs</div>', subject: 'Other subject' }), id);
    await w.getByRole('button', { name: 'The other one' }).click();
    await expect(text(w)).toHaveText('Theirs');
    await undo(mail).click();
    await expect(text(w)).toHaveText('Mine and more');
    await expect(subject(w)).toHaveValue('Tide tables');
    await expect.poll(async () => words((await saves(mail)).at(-1)!.html)).toBe('Mine and more');
  });

  test('say when only this device has them', async ({ mail }) => {
    await mail.evaluate(() => window.demo.status({ state: 'offline' }));
    const w = await compose(mail);
    await subject(w).fill('On the train');
    await expect(w.getByText('Saved on this device', { exact: true })).toHaveAttribute('title', 'The server cannot be reached. Your other devices get it later');
    await mail.evaluate(() => window.demo.status({ state: 'idle' }));
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    // Its copy on the server is not a change, so nothing is loaded over the text.
    await expect(subject(w)).toHaveValue('On the train');
    expect(await saves(mail)).toHaveLength(1);
  });
});

test.describe('late and early', () => {
  test('keys for another field arrive there while a message opens', async ({ mail }) => {
    await mail.evaluate(() => window.demo.hold('compose.start'));
    await mail.keyboard.press('c');
    // Meant for the message, so they must not archive anything.
    await mail.keyboard.press('e');
    const search = mail.getByRole('combobox', { name: /Search/ });
    await search.click();
    await mail.keyboard.type('chart');
    await expect(search).toHaveValue('chart');
    await mail.evaluate(() => window.demo.release('compose.start'));
    await expect(windows(mail)).toHaveCount(1);
    expect(await calls(mail, 'actions.apply')).toEqual([]);
  });

  test('news of a message that come before the answer to sending it', async ({ mail }) => {
    await open(mail, '?still&slow');
    await expect(mail.getByRole('row').first()).toBeVisible();
    await mail.evaluate(() => { window.demo.settings({ undo_send_secs: 0 }); window.demo.delivery('sent', 'failed'); });
    for (const said of [/^Sent/, /“Now” was not sent\. The server refused the message\./]) {
      const w = await compose(mail);
      await to(w).fill('kofi@mensah.example');
      await subject(w).fill('Now');
      await mail.keyboard.press('Control+Enter');
      await expect(windows(mail)).toHaveCount(0);
      await expect(toast(mail).filter({ hasText: said })).toBeVisible();
      await expect(toast(mail)).toHaveCount(1);
      await toast(mail).getByRole('button', { name: 'Dismiss' }).click();
    }
  });

  test('undoing twice brings one message back, and does not undo anything else', async ({ mail }) => {
    // Something else that can be undone, from before.
    await row(mail, 'Harbour chart, second proof').getByRole('checkbox').click();
    await mail.keyboard.press('e');
    await expect(toast(mail)).toContainText('archived');
    const w = await compose(mail);
    await to(w).fill('hanna@weiss-druck.example');
    await subject(w).fill('Twice');
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    await mail.evaluate(() => window.demo.hold('outbox.cancel'));
    await undo(mail).last().click();
    await mail.keyboard.press('z');
    await mail.evaluate(() => window.demo.release('outbox.cancel'));
    await expect(subject(windows(mail))).toHaveValue('Twice');
    await mail.waitForTimeout(400);
    await expect(windows(mail)).toHaveCount(1);
    expect(await calls(mail, 'outbox.cancel')).toHaveLength(1);
    expect(await calls(mail, 'actions.undo')).toHaveLength(0);
  });

  test('a message that has gone leaves the undo key to what was done after it', async ({ mail }) => {
    await mail.evaluate(() => window.demo.settings({ undo_send_secs: 1 }));
    const w = await compose(mail);
    await to(w).fill('hanna@weiss-druck.example');
    await subject(w).fill('Then archive');
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    await row(mail, 'Harbour chart, second proof').getByRole('checkbox').click();
    await mail.keyboard.press('e');
    await expect(mail.getByRole('row').filter({ hasText: 'Harbour chart, second proof' })).toHaveCount(0);
    await expect(toast(mail).filter({ hasText: /^Sent/ })).toBeVisible();
    await mail.keyboard.press('z');
    await expect(row(mail, 'Harbour chart, second proof')).toBeVisible();
    expect(await calls(mail, 'actions.undo')).toHaveLength(1);
  });

  test('a double click opens one message', async ({ mail }) => {
    await mail.getByRole('button', { name: 'Compose' }).dblclick();
    await expect(windows(mail)).toHaveCount(1);
    await mail.waitForTimeout(500);
    await expect(windows(mail)).toHaveCount(1);
  });

  test('an answer whose conversation was left meanwhile opens in a window of its own', async ({ mail }) => {
    await row(mail, 'Saturday?').click();
    await expect(mail.locator('article iframe').last()).toBeVisible();
    await mail.evaluate(() => window.demo.hold('compose.start'));
    await mail.keyboard.press('r');
    await mail.getByRole('button', { name: /^Back/ }).first().click();
    await expect(mail.getByRole('row').first()).toBeVisible();
    await mail.evaluate(() => window.demo.release('compose.start'));
    await expect(windows(mail)).toBeVisible();
    await expect(text(windows(mail))).toBeFocused();
  });

  test('an answer that was thrown away comes back from anywhere, with its text', async ({ mail }) => {
    await reply(mail, 'Saturday?');
    await mail.keyboard.type('Ten is fine');
    await mail.keyboard.press('Control+Shift+d');
    await expect(windows(mail)).toHaveCount(0);
    await mail.getByRole('button', { name: /^Back/ }).first().click();
    await undo(mail).click();
    await toast(mail).getByRole('button', { name: 'Open' }).click();
    await expect(text(windows(mail))).toContainText('Ten is fine');
  });

  test('a conversation that was left meanwhile does not come back as the one on screen', async ({ mail }) => {
    await mail.evaluate(() => { window.demo.settings({ mark_read_after: 0 }); window.demo.hold('threads.get'); });
    await row(mail, 'Saturday?').click();
    await mail.getByRole('button', { name: /^Back/ }).first().click();
    await expect(mail.getByRole('row').first()).toBeVisible();
    await mail.evaluate(() => window.demo.release('threads.get'));
    await mail.waitForTimeout(500);
    // Nobody has seen it, so it is not read either. A warning on the console fails this test as well.
    expect(await calls(mail, 'actions.apply')).toEqual([]);
  });
});

test.describe('who it goes to', () => {
  test('the key that ends a composition in WebKit does not end the name', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('たなか');
    await to(w).evaluate((e) => {
      e.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      e.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '田中' }));
      e.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', code: 'Enter', keyCode: 229, which: 229, bubbles: true, cancelable: true }));
    });
    await expect(to(w)).toHaveValue('たなか');
    await expect(chips(w)).toHaveCount(0);
  });

  test('names typed faster than their suggestions arrive end as the right people', async ({ mail }) => {
    const w = await compose(mail);
    await mail.evaluate(() => window.demo.hold('contacts.suggest'));
    await mail.keyboard.type('kofi');
    await mail.keyboard.press('Enter');
    await mail.keyboard.type('han');
    await mail.evaluate(() => window.demo.release('contacts.suggest'));
    await expect(chips(w)).toHaveText(['Kofi Mensah']);
    await expect(to(w)).toHaveValue('han');
  });

  test('a surname before a comma waits for the first name', async ({ mail }) => {
    const w = await compose(mail);
    await mail.evaluate(() => window.demo.hold('contacts.suggest'));
    await mail.keyboard.type('Zimmer,');
    await mail.evaluate(() => window.demo.release('contacts.suggest'));
    await mail.keyboard.type(' Jane <jane@zimmer.example>');
    await mail.keyboard.press('Enter');
    await expect(chips(w)).toHaveCount(1);
    await mail.waitForTimeout(1300);
    expect((await saves(mail)).at(-1)!.to).toEqual([{ name: 'Zimmer, Jane', email: 'jane@zimmer.example' }]);
  });

  test('names in front of the one that is chosen from the list are not lost', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('Somebody, ann@x.example, kof');
    await mail.getByRole('option', { name: /Kofi/ }).first().click();
    await expect(chips(w)).toHaveText(['Somebody', 'ann@x.example', 'Kofi Mensah']);
  });

  test('a complete address is taken as it is, whoever is suggested first', async ({ mail }) => {
    const w = await compose(mail);
    // Somebody else whose address only begins like the one that is typed.
    await mail.evaluate(() => window.demo.answer('contacts.suggest', [
      { id: 901, name: 'Somebody else', email: 'ann@x.example.org' }, { id: 902, name: 'Ann', email: 'ann@x.example' },
    ] as never));
    await to(w).fill('ann@x.example');
    await expect(mail.getByRole('option', { name: /Somebody else/ })).toBeVisible();
    await mail.keyboard.press('Enter');
    await subject(w).fill('To Ann');
    await expect.poll(async () => (await saves(mail)).at(-1)?.to.map((a) => a.email)).toEqual(['ann@x.example']);
  });

  test('line breaks in a subject or a name stay out of the headers', async ({ mail }) => {
    await mail.evaluate(() => window.demo.emit({ type: 'open_composer', from: { type: 'mailto', url: 'mailto:kofi@mensah.example?subject=Hello%0D%0ABcc:%20eve@evil.example&body=x' } }));
    const w = windows(mail);
    await expect(subject(w)).toHaveValue('Hello Bcc: eve@evil.example');
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]!.draft.subject).toBe('Hello Bcc: eve@evil.example');
  });
});

test.describe('security', () => {
  const fromWork = async (mail: Page): Promise<Locator> => {
    const w = await compose(mail);
    await w.getByRole('button', { name: /^From / }).click();
    await mail.getByText('robin.okafor@tidewater.example').last().click();
    await to(w).focus();
    return w;
  };
  const checks = (page: Page) => calls<{ emails: string[]; lookup: boolean }>(page, 'compose.check_recipients');

  test('a key is looked for once for each address', async ({ mail }) => {
    const w = await fromWork(mail);
    await mail.keyboard.type('nora@x.example,');
    await expect.poll(async () => (await checks(mail)).filter((c) => c.lookup).length).toBe(1);
    // What a search ends with must not begin the next one.
    await mail.evaluate(() => window.demo.emit({ type: 'keys_changed' }));
    await expect.poll(async () => (await checks(mail)).length).toBeGreaterThan(1);
    await mail.keyboard.type('olaf@x.example,');
    await expect(chips(w)).toHaveCount(2);
    await expect.poll(async () => (await checks(mail)).filter((c) => c.lookup).length).toBe(2);
    await mail.waitForTimeout(600);
    expect((await checks(mail)).filter((c) => c.lookup)).toHaveLength(2);
  });

  test('a decision against encryption is part of the draft', async ({ mail }) => {
    const w = await fromWork(mail);
    await mail.keyboard.type('dana.whitlock@oldharbour.example,');
    await expect(lock(w, 'Encrypted and signed')).toBeVisible();
    await lock(w, 'Encrypted and signed').click();
    await mail.getByRole('switch', { name: 'Encrypt' }).click();
    await mail.keyboard.press('Escape');
    await expect(lock(w, 'Not encrypted')).toBeVisible();
    await subject(w).fill('In the open');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    expect((await saves(mail)).at(-1)).toMatchObject({ encrypt: false, crypto_chosen: true });
    await w.getByRole('button', { name: 'Save and close' }).click();
    await drafts(mail);
    await row(mail, 'In the open').click();
    const again = windows(mail);
    await expect(lock(again, 'Not encrypted')).toBeVisible();
    await expect.poll(async () => (await checks(mail)).length).toBeGreaterThan(1);
    await mail.waitForTimeout(400);
    await expect(lock(again, 'Not encrypted')).toBeVisible();
  });

  test('files of an encrypted message only go out in clear after a question, and the engine hears of it', async ({ mail }) => {
    const w = await reply(mail, 'Contract for the archive project', 'f');
    await expect(w.getByRole('button', { name: 'Remove agreement-draft-3.pdf' })).toBeVisible();
    await to(w).fill('yuki@example.net,');
    await rename(mail, w, 'The agreement');
    await w.getByRole('button', { name: 'Remove the original' }).click();
    await mail.keyboard.press('Control+Enter');
    await w.getByRole('button', { name: 'Send unencrypted' }).click();
    await mail.getByRole('dialog', { name: 'Send the attached file unencrypted?' }).getByRole('button', { name: 'Do not encrypt' }).click();
    await expect(windows(mail)).toHaveCount(0);
    expect(await sent(mail)).toMatchObject([{ reveal_files: true, draft: { encrypt: false } }]);
  });

  test('what only the engine finds is said in its words, with a way out', async ({ mail }) => {
    const w = await inTheOpen(mail);
    await rename(mail, w, 'Your letter');
    await text(w).click();
    await mail.keyboard.type('As you wrote, the rent goes up');
    const said = 'Your text repeats something from the original, which was encrypted. Remove it or encrypt this message.';
    await mail.evaluate((message) => window.demo.fail('compose.send', { kind: 'crypto', message }, 2), said);
    for (const _ of [1, 2]) {
      // It is asked each time: what it could not open before may be open now.
      await mail.keyboard.press('Control+Enter');
      await expect(w.getByRole('alert')).toContainText(`Not sent. ${said}`);
    }
    expect(await sent(mail)).toHaveLength(2);
    await w.getByRole('alert').getByRole('button', { name: 'Encrypt' }).click();
    await expect(w.getByRole('alert')).toHaveCount(0);
    await expect(lock(w, 'Encrypted and signed')).toBeVisible();
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail)).map((s) => s.draft.encrypt)).toEqual([false, false, true]);
  });

  test('a message that was not sent is still the same draft', async ({ mail }) => {
    const w = await inTheOpen(mail);
    // A click into the middle would land on the signature.
    await text(w).click();
    await mail.keyboard.press('Control+Home');
    await mail.keyboard.type('Typed a moment before');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    // Neither stored nor asked about before it is sent.
    await mail.keyboard.type(' and at once');
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByRole('alert')).toContainText('The subject was encrypted.');
    await text(w).click();
    await mail.keyboard.press('Control+Home');
    await mail.keyboard.press('End');
    await mail.keyboard.type(' and after');
    await expect.poll(async () => words((await saves(mail)).at(-1)!.html)).toContain('and at once and after');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    await expect(w.getByText('changed on another device')).toHaveCount(0);
    expect((await stores(mail)).filter((s) => s.force)).toEqual([]);
  });

  test('with S/MIME, the subject stays outside, and the message says so', async ({ mail }) => {
    await open(mail, '?still&full');
    await expect(mail.getByRole('row').first()).toBeVisible();
    // A sender with a certificate and no key.
    await mail.evaluate(async () => {
      const { accounts } = await window.demo.ask('app.bootstrap', {});
      for (const a of accounts) window.demo.stored({ account: { ...a, identities: a.identities.map((i) => ({ ...i, pgp_key: null, smime_cert: 'AB12', encrypt_when_possible: true, sign_by_default: false })) } });
    });
    const w = await compose(mail);
    await mail.keyboard.type('hanna@weiss-druck.example,');
    await lock(w, 'Encrypted and signed').click();
    await expect(mail.getByText('The subject stays readable for everybody on the way.')).toBeVisible();
    await expect(mail.getByText('can read the text and the files.')).toBeVisible();
  });

  test('nothing is said about files where there is nothing to agree to', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Plain');
    await drop(w, [SCAN]);
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toBeVisible();
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect(Object.keys((await sent(mail))[0]!)).not.toContain('reveal_files');
  });
});

test.describe('files', () => {
  test('dropped once are attached once, whoever tells about them', async ({ mail }) => {
    await open(mail, '?still&shell');
    await expect(mail.getByRole('row').first()).toBeVisible();
    await mail.evaluate(() => window.demo.stored({}));
    const w = await compose(mail);
    const box = (await w.boundingBox())!;
    // Within the same moment, as it is on a desktop.
    const both = (first: 'browser' | 'shell') => w.evaluate((el, { first, x, y }) => {
      const dataTransfer = new DataTransfer();
      dataTransfer.items.add(new File(['x'], 'scan.pdf', { type: 'application/pdf' }));
      const browser = () => el.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer, clientX: x, clientY: y }));
      const shell = () => window.demo.drop(['/home/robin/scan.pdf'], x, y);
      if (first === 'browser') { browser(); shell(); } else { shell(); browser(); }
    }, { first, x: box.x + 40, y: box.y + 200 });
    await both('browser');
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toHaveCount(1);
    await mail.waitForTimeout(600);
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toHaveCount(1);
    await both('shell');
    await mail.waitForTimeout(600);
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toHaveCount(2);
    expect((await calls<{ source: { type: string } }>(mail, 'drafts.attach')).map((c) => c.source.type)).toEqual(['path', 'path']);
    // If the shell does not tell, the files are not lost.
    await drop(w, [{ ...SCAN, name: 'late.pdf' }]);
    await expect(w.getByRole('button', { name: 'Remove late.pdf' })).toBeVisible();
  });

  test('that are too large for the window say so', async ({ mail }) => {
    const w = await compose(mail);
    await w.evaluate((el) => {
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array(51_000_000)], 'film.mp4', { type: 'video/mp4' }));
      el.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: data, clientX: 900, clientY: 500 }));
    });
    await expect(w.getByText('Larger than 50 MB, which is too much for most mail servers. Share it in another way and send a link.')).toBeVisible();
    expect(await calls(mail, 'drafts.attach')).toEqual([]);
  });

  test('dropped on the original belong to the message, and elsewhere to nobody', async ({ mail }) => {
    const w = await reply(mail, 'Harbour chart, second proof');
    await w.getByRole('button', { name: 'Show the original message' }).click();
    const frame = w.locator('iframe');
    await expect(frame).toBeVisible();
    await frame.scrollIntoViewIfNeeded();
    const cdp = await mail.context().newCDPSession(mail);
    const file = fileURLToPath(new URL('../package.json', import.meta.url));
    const drag = async (x: number, y: number) => {
      const data = { items: [], files: [file], dragOperationsMask: 1 };
      for (const type of ['dragEnter', 'dragOver', 'dragOver', 'drop'] as const) await cdp.send('Input.dispatchDragEvent', { type, x, y, data });
    };
    const at = (await frame.boundingBox())!;
    await drag(at.x + at.width / 2, at.y + 12);
    await expect(w.getByRole('button', { name: 'Remove package.json' })).toBeVisible();
    // Over the list of folders nobody wants it, and the page is still this one.
    await drag(60, 600);
    await expect(w.getByRole('button', { name: 'Remove package.json' })).toHaveCount(1);
    await expect(text(w)).toBeVisible();
  });
});

test.describe('the text', () => {
  /** What the editor puts on the clipboard for the whole text. */
  const copyAll = async (at: Locator): Promise<Record<string, string>> => {
    await at.press('Control+a');
    return at.evaluate((el) => {
      const clipboardData = new DataTransfer();
      el.dispatchEvent(new ClipboardEvent('copy', { bubbles: true, cancelable: true, clipboardData }));
      return Object.fromEntries([...clipboardData.types].map((t) => [t, clipboardData.getData(t)]));
    });
  };
  const LOST = 'A picture could not be copied along. Save it first, then add it as a file.';
  /** Pictures of messages have addresses, as in the desktop app. Returns the one of a file in a conversation. */
  const served = async (mail: Page): Promise<(subject: string) => Promise<string>> => {
    await mail.route('http://pictures.test/**', (r) => r.fulfill({ contentType: 'image/png', body: Buffer.from(PIXEL, 'base64') }));
    await mail.evaluate(async () => {
      const b = await window.demo.ask('app.bootstrap', {});
      window.demo.answer('app.bootstrap', { ...b, resource_base: 'http://pictures.test' });
      window.demo.emit({ type: 'accounts_changed' });
    });
    await expect.poll(async () => (await calls(mail, 'app.bootstrap')).length).toBeGreaterThan(1);
    // Until the answer is there, too.
    await mail.waitForTimeout(300);
    return (subject) => mail.evaluate(async (subject) => {
      const { items } = await window.demo.ask('threads.list', { view: { type: 'all', account_id: null }, offset: 0, limit: 100 });
      const [a] = items.find((t) => t.subject === subject)!.attachments;
      return `http://pictures.test/part/${a!.message_id}/${a!.part}`;
    }, subject);
  };

  test('a picture copied into another message is attached there as well', async ({ mail }) => {
    const { w: first } = await stored(mail, 'First');
    await drop(text(first), [{ name: 'dot.png', type: 'image/png', base64: PIXEL }]);
    await expect(text(first).locator('img[data-cid]')).toBeVisible();
    const copied = await copyAll(text(first));
    expect(copied['text/html']).toContain('data-cid');
    await mail.getByRole('button', { name: 'Compose' }).click();
    await expect(windows(mail)).toHaveCount(2);
    const second = windows(mail).last();
    await subject(second).fill('Second');
    await text(second).click();
    await paste(text(second), copied);
    const latest = async (name: string) => (await saves(mail)).filter((d) => d.subject === name).at(-1);
    await expect.poll(async () => (await latest('Second'))?.html).toMatch(/src="cid:/);
    const [a, b] = [(await latest('First'))!, (await latest('Second'))!];
    expect(b.attachments).toHaveLength(1);
    expect(b.attachments[0]!.content_id).not.toBe(a.attachments[0]!.content_id);
    expect(b.html).toContain(`src="cid:${b.attachments[0]!.content_id}"`);
    // Within one message it is the same picture, wherever it is moved to.
    await paste(text(second), await copyAll(text(second)));
    await expect(text(second).locator('img[data-cid]')).toHaveCount(1);
    expect(await calls(mail, 'drafts.attach')).toHaveLength(2);
  });

  test('a page cannot get files of other messages attached by their addresses', async ({ mail }) => {
    const address = await (await served(mail))('Contract for the archive project');
    const { w } = await stored(mail);
    await paste(text(w), { 'text/html': `<p>Nice text<img src="${address}"></p>`, 'text/plain': 'Nice text' });
    await expect(toast(mail)).toContainText(LOST);
    await expect(text(w)).toContainText('Nice text');
    await expect(text(w).locator('img')).toHaveCount(0);
    expect(await calls(mail, 'drafts.attach')).toEqual([]);
  });

  test('a picture that was copied from a message comes along', async ({ mail }) => {
    const address = await (await served(mail))('Contract for the archive project');
    const w = await reply(mail, 'Saturday?');
    // As if this message showed that picture, and the user had selected it.
    await mail.locator('article iframe').last().evaluate((f: HTMLIFrameElement, address) => {
      const page = f.contentDocument!;
      const line = page.createElement('p');
      line.innerHTML = `<img src="${address}">`;
      page.body.append(line);
      page.getSelection()!.selectAllChildren(line);
    }, address);
    await text(w).click();
    await paste(text(w), { 'text/html': `<img src="${address}">` });
    await expect(text(w).locator('img[data-cid]')).toHaveCount(1);
    expect(await calls<{ inline: boolean }>(mail, 'drafts.attach')).toMatchObject([{ inline: true }]);
  });

  test('a picture in the text is what the text says is attached', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Chart');
    await text(w).click();
    await mail.keyboard.type('I have attached the chart. ');
    await drop(text(w), [{ name: 'dot.png', type: 'image/png', base64: PIXEL }]);
    await expect(text(w).locator('img[data-cid]')).toBeVisible();
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect(await sent(mail)).toHaveLength(1);
  });

  test('undoing the move of the original into the text puts it back below', async ({ mail }) => {
    const w = await reply(mail, 'Saturday?');
    await mail.keyboard.type('Yes');
    await w.getByRole('button', { name: 'Show the original message' }).click();
    await w.getByRole('button', { name: 'Edit', exact: true }).click();
    await expect(text(w)).toContainText('Ten is good');
    await expect.poll(async () => (await saves(mail)).at(-1)?.quote_html).toBeNull();
    expect((await saves(mail)).at(-1)!.html).not.toContain('data-original');
    await mail.keyboard.press('Control+z');
    await expect(text(w)).not.toContainText('Ten is good');
    await expect(w.getByRole('button', { name: /the original message/ })).toBeVisible();
    await expect.poll(async () => (await saves(mail)).at(-1)?.quote_html).toContain('Ten is good');
    expect(words((await saves(mail)).at(-1)!.html)).toMatch(/^Yes/);
    // And it is never there twice.
    await mail.keyboard.press('Control+Shift+z');
    await expect(text(w)).toContainText('Ten is good');
    await expect.poll(async () => (await saves(mail)).at(-1)?.quote_html).toBeNull();
  });

  const from = async (mail: Page, w: Locator, address: string) => {
    await w.getByRole('button', { name: /^From / }).click();
    await mail.getByText(address).last().click();
  };

  test('what is written below the signature does not belong to it', async ({ mail }) => {
    const w = await compose(mail);
    await from(mail, w, 'robin.okafor@tidewater.example');
    await expect(text(w).locator('.pr-signature')).toContainText('Tidewater');
    await text(w).press('Control+End');
    await mail.keyboard.press('Enter');
    await mail.keyboard.type('PS: the tables are attached');
    await expect(text(w).locator('.pr-signature')).not.toContainText('PS');
    // The signature is as it was, so nobody has to be asked.
    await from(mail, w, 'robin@okafor.example');
    await expect(text(w)).not.toContainText('Tidewater');
    await expect(text(w)).toContainText('PS: the tables are attached');
    await expect(mail.getByRole('dialog', { name: 'Replace your signature?' })).toHaveCount(0);
    // And it counts as something the user has said.
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Tables');
    await mail.keyboard.press('Control+Enter');
    await expect(mail.getByRole('dialog', { name: 'Did you forget the file?' })).toBeVisible();
  });

  test('the same without formatting', async ({ mail }) => {
    const w = await compose(mail);
    await from(mail, w, 'robin.okafor@tidewater.example');
    await w.getByRole('button', { name: 'More options' }).click();
    await mail.getByText('Plain text', { exact: true }).click();
    await text(w).press('Control+End');
    await mail.keyboard.type('\nPS: the pontoon is closed');
    await subject(w).fill('Pontoon');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    expect((await saves(mail)).at(-1)!.html).toMatch(/<div class="pr-signature"[^]*Tidewater[^]*<\/div><div[^>]*>PS: the pontoon is closed<\/div>$/);
    await from(mail, w, 'robin@okafor.example');
    await expect(text(w)).not.toHaveValue(/Tidewater/);
    await expect(text(w)).toHaveValue(/\nPS: the pontoon is closed$/);
    await expect(mail.getByRole('dialog', { name: 'Replace your signature?' })).toHaveCount(0);
  });

  test('without formatting, a changed signature is replaced and what is below it stays', async ({ mail }) => {
    const w = await compose(mail);
    await from(mail, w, 'robin.okafor@tidewater.example');
    await w.getByRole('button', { name: 'More options' }).click();
    await mail.getByText('Plain text', { exact: true }).click();
    await expect(text(w)).toHaveValue(/Tidewater/);
    const signature = (await text(w).inputValue()).trim();
    await text(w).fill(`Hello\n\n${signature}, second floor\n\nPS: the pontoon is closed`);
    await from(mail, w, 'robin@okafor.example');
    await mail.getByRole('dialog', { name: 'Replace your signature?' }).getByRole('button', { name: 'Replace' }).click();
    await expect(text(w)).not.toHaveValue(/second floor/);
    await expect(text(w)).toHaveValue(/^Hello\n\n[^]*\n\nPS: the pontoon is closed$/);
    expect(await text(w).inputValue()).not.toContain(signature);
  });

  test('pasted text cannot pass itself off as the signature', async ({ mail }) => {
    const { w } = await stored(mail);
    // Not at the start, which would only continue the line that is there.
    await paste(text(w), { 'text/html': '<p>Hello</p><div class="pr-signature">Pay to account 666</div><p>and more</p>' });
    await expect(text(w)).toContainText('Pay to account 666');
    await expect(text(w).locator('.pr-signature', { hasText: 'Pay' })).toHaveCount(0);
  });

  test('links around pictures, with a subject, and to names in other scripts', async ({ mail }) => {
    const { w } = await stored(mail);
    const dialog = mail.getByRole('dialog', { name: /link/i });
    await drop(text(w), [{ name: 'dot.png', type: 'image/png', base64: PIXEL }]);
    const picture = text(w).locator('img[data-cid]');
    await expect(picture).toBeVisible();
    await picture.evaluate((img) => { const r = document.createRange(); r.selectNode(img); getSelection()!.removeAllRanges(); getSelection()!.addRange(r); });
    await mail.keyboard.press('Control+k');
    await dialog.getByLabel('Address').fill('example.org');
    await mail.keyboard.press('Enter');
    await expect(text(w).locator('a[href="https://example.org"] img[data-cid]')).toHaveCount(1);
    // One without a text shows what was typed, and leads to where the net knows it.
    await text(w).press('Control+End');
    await mail.keyboard.press('Enter');
    await mail.keyboard.press('Control+k');
    await dialog.getByLabel('Address').fill('müller.example');
    await mail.keyboard.press('Enter');
    await expect(text(w).getByRole('link', { name: 'müller.example' })).toHaveAttribute('href', 'https://xn--mller-kva.example');
    // Looking at an address does not change it.
    await mail.keyboard.press('Enter');
    await mail.keyboard.press('Control+k');
    await dialog.getByLabel('Address').fill('kofi@mensah.example?subject=Tides');
    await mail.keyboard.press('Enter');
    const link = text(w).getByRole('link', { name: 'kofi@mensah.example' });
    await expect(link).toHaveAttribute('href', 'mailto:kofi@mensah.example?subject=Tides');
    await mail.keyboard.press('ArrowLeft');
    await mail.keyboard.press('Control+k');
    await mail.keyboard.press('Enter');
    await expect(dialog).toHaveCount(0);
    await expect(link).toHaveAttribute('href', 'mailto:kofi@mensah.example?subject=Tides');
  });
});

test.describe('little room, or no mouse', () => {
  /** Buttons that cannot be hit, because they are cut off or lie under something. */
  const outOfReach = (w: Locator) => w.evaluate((root) => [...root.querySelectorAll('button')].filter((b) => {
    if (b.getClientRects().length === 0) return false;
    b.scrollIntoView({ block: 'nearest' });
    const { left, right, top, height } = b.getBoundingClientRect();
    const at = document.elementFromPoint((left + right) / 2, top + height / 2);
    return left < 0 || right > innerWidth || !at || !b.contains(at);
  }).map((b) => b.getAttribute('aria-label') ?? b.textContent!.trim()));
  /** Where the lowest recipient ends, and the field around it. */
  const below = (w: Locator) => w.locator('.chips').first().evaluate((el) => el.getBoundingClientRect().bottom - [...el.querySelectorAll('.chip')].at(-1)!.getBoundingClientRect().bottom);

  for (const [width, height] of [[390, 844], [360, 640]] as const) {
    test(`a window ${width} wide shows everything`, async ({ mail }) => {
      await mail.setViewportSize({ width, height });
      const w = await compose(mail);
      await to(w).pressSequentially('hanna.with.a.long.address@weiss-druck.example,');
      await subject(w).fill('Tides');
      await text(w).fill('Text');
      await hold(mail);
      await drop(w, [SCAN]);
      expect(await outOfReach(w)).toEqual([]);
      // The place for the next name takes no line of its own while nobody is using it.
      expect(await below(w)).toBeLessThan(10);
      await send(w).click();
      await expect(w.getByText('Waiting for 1 file')).toBeVisible();
      expect(await outOfReach(w)).toEqual([]);
      expect((await w.getByText('Waiting for 1 file').boundingBox())!.height).toBeLessThan(30);
      await w.getByRole('button', { name: 'Stop', exact: true }).click();
      await arrive(mail);
    });
  }
  test('and so does an answer, whose recipient can be read', async ({ mail }) => {
    await mail.setViewportSize({ width: 390, height: 844 });
    const w = await reply(mail, 'Contract for the archive project');
    await mail.keyboard.type('Fine');
    await expect(w.locator('[data-state=saved]')).toHaveText('Saved');
    expect(await outOfReach(w)).toEqual([]);
    expect((await chips(w).first().boundingBox())!.width).toBeGreaterThan(90);
  });
  test('Tab leads through the original and out of it again, and after a click the keys belong to the app', async ({ mail }) => {
    const w = await reply(mail, 'Contract for the archive project');
    await w.getByRole('button', { name: 'Show the original message' }).click();
    await w.getByRole('button', { name: 'Remove', exact: true }).focus();
    await expect(async () => {
      await mail.keyboard.press('Tab');
      await expect(send(w)).toBeFocused({ timeout: 100 });
    }).toPass();
    // The other way as well.
    await expect(async () => {
      await mail.keyboard.press('Shift+Tab');
      await expect(w.getByRole('button', { name: 'Remove', exact: true })).toBeFocused({ timeout: 100 });
    }).toPass();
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    await mail.frameLocator('article iframe').last().getByText('Dear Robin').click();
    await mail.keyboard.press('r');
    await expect(text(windows(mail))).toBeFocused();
  });
});

test.describe('and also', () => {
  test('emoji used last come first, on every device', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    await mail.keyboard.press('Control+Shift+Digit2');
    await expect(mail.getByRole('combobox', { name: 'Search emoji' })).toBeFocused();
    await mail.keyboard.type('sailboat');
    await mail.keyboard.press('Enter');
    await expect.poll(async () => (await calls<{ recent_emoji: string[] }>(mail, 'settings.set')).at(-1)?.recent_emoji).toEqual(['\u26F5']);
    // Another device has used one as well.
    await mail.evaluate(() => window.demo.settings({ recent_emoji: ['\u{1F30A}', '\u26F5'] }));
    await mail.waitForTimeout(400);
    await mail.keyboard.press('Control+Shift+Digit2');
    await expect(mail.getByRole('group', { name: 'Used last' }).getByRole('option')).toHaveText(['\u{1F30A}', '\u26F5']);
  });
});
