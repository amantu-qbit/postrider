// What the composer promises: nothing written gets lost, nothing leaves by mistake, and all of it
// works without a mouse.
import type { Draft } from '../src/lib/ipc/api.gen';
import type { Locator, Page } from '@playwright/test';
import { arrive, calls, compose, drop, hold, paste, PIXEL, reply, saves, SCAN, send, sent, subject, text, to, toast, windows, words } from './composer';
import { expect, open, row, rpc, test } from './demo';

// These are whole stories, and a busy machine needs its time for them. Every single step has to be as quick as elsewhere.
test.describe.configure({ timeout: process.env.PATIENT ? 90_000 : 30_000 });

test.describe('nothing gets lost', () => {
  test('text is stored a second after the last change, and not before anything was written', async ({ mail }) => {
    const w = await compose(mail);
    await mail.waitForTimeout(1300);
    expect(await saves(mail)).toEqual([]);
    await subject(w).fill('Tide tables');
    await text(w).click();
    await mail.keyboard.type('The new ones');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    const stored = await saves(mail);
    expect(stored).toHaveLength(1);
    expect(stored[0]).toMatchObject({ subject: 'Tide tables', rev: 0 });
    expect(words(stored[0]!.html)).toBe('The new ones');
    // The next one hands back the number of the version it is based on.
    await mail.keyboard.type(' are here.');
    await expect.poll(async () => (await saves(mail)).length).toBe(2);
    expect((await saves(mail))[1]!.rev).toBe(1);
  });

  test('an untouched message leaves nothing behind', async ({ mail }) => {
    await compose(mail);
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    expect(await saves(mail)).toEqual([]);
    // Given back, since the engine may hold files for it.
    await expect.poll(async () => (await calls(mail, 'drafts.discard')).length).toBe(1);
    // Also one that was stored and emptied again.
    const w = await compose(mail);
    await subject(w).fill('x');
    await expect.poll(async () => (await saves(mail)).length).toBe(1);
    await subject(w).fill('');
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    await expect.poll(async () => (await calls(mail, 'drafts.discard')).length).toBe(2);
  });

  test('closing stores what was typed a moment ago, and the draft opens as it was', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('hanna@weiss-druck.example');
    await mail.keyboard.press('Tab');
    await subject(w).fill('Paper');
    await mail.keyboard.press('Enter');
    await mail.keyboard.type('Uncoated');
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    await mail.getByRole('link', { name: /Drafts/ }).first().click();
    await row(mail, 'Paper').click();
    const again = windows(mail).last();
    await expect(text(again)).toContainText('Uncoated');
    await expect(again.getByRole('button', { name: /^hanna@weiss-druck.example/ })).toBeVisible();
  });

  test('a failure is said, keeps the window open, and goes away once it works', async ({ mail }) => {
    const w = await compose(mail);
    await mail.evaluate(() => window.demo.fail('drafts.save', { kind: 'storage', message: 'The disk is full.', detail: 'SQLITE_FULL' }, 2));
    await subject(w).fill('Important');
    await expect(w.getByText('The disk is full.')).toBeVisible();
    await expect(w.getByText('Not saved', { exact: true })).toBeVisible();
    await subject(w).focus();
    await mail.keyboard.press('Escape');
    await expect(w.getByText('The disk is full.')).toBeVisible();
    await expect(subject(w)).toHaveValue('Important');
    await w.getByRole('button', { name: 'Try again' }).click();
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    await expect(w.getByText('The disk is full.')).toHaveCount(0);
  });

  const locked = (mail: Page) => mail.getByRole('heading', { name: 'Your mail is locked' });
  async function unlock(mail: Page): Promise<void> {
    await mail.getByLabel('Passphrase').fill('demo');
    await mail.keyboard.press('Enter');
    await expect(mail.getByRole('row').first()).toBeVisible();
  }
  test('locking waits until everything is stored', async ({ mail }) => {
    await open(mail, '?still&store=locked#/inbox');
    await unlock(mail);
    const w = await compose(mail);
    await subject(w).fill('Before the lock');
    await mail.keyboard.press('Control+l');
    await expect(locked(mail)).toBeVisible();
    expect(await mail.evaluate(() => window.demo.calls.map((c) => c.method).filter((m) => m === 'drafts.save' || m === 'app.lock'))).toEqual(['drafts.save', 'app.lock']);
    await expect(windows(mail)).toHaveCount(0);
    // Nothing of it was kept in the meantime, but which one it was.
    await unlock(mail);
    await expect(subject(windows(mail))).toHaveValue('Before the lock');
    await expect(windows(mail)).toHaveCount(1);
  });

  test('locking waits for a file on its way, which would be lost as well', async ({ mail }) => {
    await open(mail, '?still&store=locked#/inbox');
    await unlock(mail);
    const w = await compose(mail);
    await subject(w).fill('With a file');
    await hold(mail);
    await drop(w, [SCAN]);
    await mail.keyboard.press('Control+l');
    await expect(mail.getByText('Locking as soon as 1 file is attached')).toBeVisible();
    expect(await calls(mail, 'app.lock')).toEqual([]);
    await arrive(mail);
    await expect(locked(mail)).toBeVisible();
    expect((await saves(mail)).at(-1)!.attachments.map((a) => a.name)).toEqual(['scan.pdf']);
  });

  test('locking asks if something cannot be stored', async ({ mail }) => {
    await open(mail, '?still&store=locked#/inbox');
    await unlock(mail);
    const w = await compose(mail);
    await mail.evaluate(() => window.demo.fail('drafts.save', { kind: 'storage', message: 'The disk is full.' }, 5));
    await subject(w).fill('Do not lose me');
    await mail.keyboard.press('Control+l');
    await mail.getByRole('dialog', { name: 'Lock and lose what you wrote?' }).getByRole('button', { name: 'Keep writing' }).click();
    await expect(subject(w)).toHaveValue('Do not lose me');
    expect(await calls(mail, 'app.lock')).toEqual([]);
  });

  test('going away stores it at once', async ({ mail }) => {
    const w = await compose(mail);
    await subject(w).fill('In a hurry');
    await mail.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pagehide')));
    expect((await saves(mail)).map((d) => d.subject)).toEqual(['In a hurry']);
  });

  test('an answer is stored and closed when its conversation is left', async ({ mail }) => {
    const w = await reply(mail, 'Saturday?');
    await expect(text(w)).toBeFocused();
    await mail.keyboard.type('Ten is fine');
    await mail.getByRole('button', { name: 'Back to the list' }).or(mail.getByRole('button', { name: /^Back/ })).first().click();
    await expect(windows(mail)).toHaveCount(0);
    await expect.poll(async () => (await saves(mail)).map((d) => words(d.html))).toEqual(['Ten is fine']);
    await row(mail, 'Saturday?').click();
    const card = mail.getByRole('button', { name: /Ten is fine/ });
    await card.click();
    await expect(text(windows(mail).last())).toContainText('Ten is fine');
  });

  test('a draft that is opened again while it is still being stored stays open', async ({ mail }) => {
    const w = await compose(mail);
    await subject(w).fill('Large');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    await hold(mail);
    await drop(w, [SCAN]);
    await subject(w).focus();
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    await mail.getByRole('link', { name: /Drafts/ }).first().click();
    await row(mail, 'Large').click();
    const again = windows(mail).last();
    await expect(again.getByRole('progressbar', { name: 'Attaching scan.pdf' })).toBeVisible();
    await text(again).click();
    await mail.keyboard.type('One more thing');
    await arrive(mail);
    await expect(again.getByRole('button', { name: 'Remove scan.pdf' })).toBeVisible();
    await expect.poll(async () => words((await saves(mail)).at(-1)!.html)).toBe('One more thing');
    expect((await saves(mail)).at(-1)!.attachments).toHaveLength(1);
    await expect(windows(mail)).toHaveCount(1);
    await expect(text(again)).toBeFocused();
  });

  test('discarding can be undone', async ({ mail }) => {
    const w = await compose(mail);
    await subject(w).fill('Second thoughts');
    await mail.keyboard.press('Control+Shift+d');
    await expect(windows(mail)).toHaveCount(0);
    await mail.getByRole('button', { name: 'Undo' }).click();
    await expect(windows(mail)).toHaveCount(0);
    await mail.getByRole('button', { name: 'Open' }).click();
    await expect(subject(windows(mail).last())).toHaveValue('Second thoughts');
  });
});

test.describe('another device', () => {
  async function stored(page: Page): Promise<{ w: Locator; id: number }> {
    const w = await compose(page);
    await subject(w).fill('Shared');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    return { w, id: (await saves(page))[0]!.id };
  }
  test('changes appear if nothing is lost by it', async ({ mail }) => {
    const { w, id } = await stored(mail);
    await mail.evaluate((id) => window.demo.draftElsewhere(id, { subject: 'Shared twice', html: '<div>From the train</div>' }), id);
    await expect(subject(w)).toHaveValue('Shared twice');
    await expect(text(w)).toHaveText('From the train');
    await mail.waitForTimeout(1200);
    expect(await saves(mail)).toHaveLength(1);
  });

  test('two versions: mine stays, the other one becomes a draft of its own', async ({ mail }) => {
    const { w, id } = await stored(mail);
    await text(w).click();
    await mail.keyboard.type('Mine');
    await mail.evaluate((id) => window.demo.draftElsewhere(id, { html: '<div>Theirs</div>' }), id);
    await expect(w.getByText('This draft was changed on another device.')).toBeVisible();
    await mail.waitForTimeout(1200);
    expect(await saves(mail)).toHaveLength(1);
    await w.getByRole('button', { name: 'Mine', exact: true }).click();
    await expect(w.getByText('This draft was changed on another device.')).toHaveCount(0);
    await expect(text(w)).toHaveText('Mine');
    expect((await calls<{ force: boolean }>(mail, 'drafts.save')).at(-1)!.force).toBe(true);
  });

  test('two versions: the other one replaces mine', async ({ mail }) => {
    const { w, id } = await stored(mail);
    await text(w).click();
    await mail.keyboard.type('Mine');
    await mail.evaluate((id) => window.demo.draftElsewhere(id, { html: '<div>Theirs</div>' }), id);
    await w.getByRole('button', { name: 'The other one' }).click();
    await expect(text(w)).toHaveText('Theirs');
  });

  test('sent or deleted elsewhere: closes, or asks if something would be lost', async ({ mail }) => {
    const first = await stored(mail);
    await mail.evaluate((id) => window.demo.draftElsewhere(id, null), first.id);
    await expect(windows(mail)).toHaveCount(0);
    await expect(mail.getByText('The draft was continued, sent or discarded somewhere else')).toBeVisible();
    await expect(toast(mail).getByRole('button', { name: 'Show drafts' })).toBeVisible();
    const w = await compose(mail);
    await subject(w).fill('Shared again');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    const id = (await saves(mail)).at(-1)!.id;
    await text(w).click();
    await mail.keyboard.type('More');
    await mail.evaluate((id) => window.demo.draftElsewhere(id, null), id);
    await expect(w.getByText('This draft was continued, sent or discarded somewhere else.')).toBeVisible();
    await w.getByRole('button', { name: 'Keep it' }).click();
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    await expect(text(w)).toHaveText('More');
  });

  test('an old version is not sent, and nothing is lost', async ({ mail }) => {
    const { w } = await stored(mail);
    await to(w).fill('kofi@mensah.example');
    await text(w).click();
    await mail.keyboard.type('Mine');
    // The news of the other version has not arrived yet, but the engine knows better.
    await mail.evaluate(() => window.demo.fail('compose.send', { kind: 'conflict', message: 'This draft was changed on another device.' }));
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByText('This draft was changed on another device.')).toBeVisible();
    await expect(text(w)).toHaveText('Mine');
    // Not a second time either, before the user has decided.
    await mail.keyboard.press('Control+Enter');
    await mail.waitForTimeout(200);
    expect(await sent(mail)).toHaveLength(1);
  });
});

test.describe('windows', () => {
  test('fold, unfold, grow and close', async ({ mail }) => {
    const w = await compose(mail);
    await subject(w).fill('Chart');
    await w.getByRole('button', { name: 'Minimise' }).click();
    await expect(text(w)).toBeHidden();
    await w.getByRole('button', { name: 'Chart' }).click();
    await expect(text(w)).toBeVisible();
    await w.getByRole('button', { name: 'Large window' }).click();
    const box = await w.boundingBox();
    expect(box!.width).toBeGreaterThan(1000);
    // Everything behind it is out of reach.
    await expect(mail.locator('.app')).toHaveAttribute('inert');
    await w.getByRole('button', { name: 'Smaller window' }).click();
    await expect(mail.locator('.app')).not.toHaveAttribute('inert');
    await w.getByRole('button', { name: 'Save and close' }).click();
    await expect(windows(mail)).toHaveCount(0);
  });

  test('up to three next to each other, then the one used longest ago folds', async ({ mail }) => {
    await mail.setViewportSize({ width: 1700, height: 900 });
    for (const name of ['One', 'Two', 'Three']) {
      await mail.getByRole('button', { name: 'Compose' }).click();
      await expect(to(windows(mail).last())).toBeFocused();
      await subject(windows(mail).last()).fill(name);
    }
    await expect(text(mail).filter({ visible: true })).toHaveCount(3);
    await subject(mail.locator('[data-composer]', { hasText: 'One' }).first()).focus();
    await mail.getByRole('button', { name: 'Compose' }).click();
    await expect(windows(mail)).toHaveCount(4);
    await expect(mail.getByRole('dialog', { name: 'Two' }).getByRole('button', { name: 'Two' })).toHaveAttribute('aria-expanded', 'false');
    await expect(mail.getByRole('dialog', { name: 'One' }).getByRole('button', { name: 'One' })).toHaveAttribute('aria-expanded', 'true');
    // Nothing lies on top of anything else.
    const boxes = [];
    for (const w of await windows(mail).all()) { const b = await w.boundingBox(); if (b) boxes.push(b); }
    boxes.sort((a, b) => a.x - b.x);
    for (let i = 1; i < boxes.length; i++) expect(boxes[i]!.x).toBeGreaterThanOrEqual(boxes[i - 1]!.x + boxes[i - 1]!.width);
  });

  test('a narrow window folds them and keeps all of them in reach', async ({ mail }) => {
    for (const name of ['One', 'Two', 'Three', 'Four', 'Five']) {
      await mail.getByRole('button', { name: 'Compose' }).click();
      await expect(to(windows(mail).last())).toBeFocused();
      await subject(windows(mail).last()).fill(name);
    }
    await mail.setViewportSize({ width: 760, height: 620 });
    await expect(text(mail).filter({ visible: true })).toHaveCount(1);
    await mail.getByRole('button', { name: /more messages/ }).click();
    await mail.getByRole('menuitem').first().click();
    await expect(text(mail).filter({ visible: true })).toHaveCount(1);
    // None of them covers the way to a new one.
    await mail.getByRole('button', { name: 'Compose' }).click();
    await expect(windows(mail)).toHaveCount(6);
  });

  test('an answer moves to a window of its own with its text and its cursor', async ({ mail }) => {
    const w = await reply(mail, 'Saturday?');
    await expect(text(w)).toBeFocused();
    await mail.keyboard.type('Ten is fine');
    for (let i = 0; i < 4; i++) await mail.keyboard.press('ArrowLeft');
    await w.getByRole('button', { name: 'Open in its own window' }).click();
    const dock = mail.getByRole('dialog', { name: 'Re: Saturday?' });
    await expect(text(dock)).toBeFocused();
    await mail.keyboard.type('very ');
    await expect(text(dock)).toContainText('Ten is very fine');
    // It does not belong to the conversation any more, so leaving that does not close it.
    await mail.getByRole('button', { name: /^Back/ }).first().click();
    await expect(dock).toBeVisible();
  });

  test('Escape closes what is on top, and the message only then', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('da');
    await expect(mail.getByRole('option', { name: /Dana/ })).toBeVisible();
    await mail.keyboard.press('Escape');
    await expect(mail.getByRole('option')).toHaveCount(0);
    await expect(w).toBeVisible();
    for (const name of ['More options', 'Emoji', /^Security/, 'More ways to send']) {
      await w.getByRole('button', { name }).click();
      const top = mail.locator('.popover');
      await expect(top).toBeVisible();
      await mail.keyboard.press('Escape');
      await expect(top).toHaveCount(0);
      await expect(w).toBeVisible();
    }
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
  });
});

test.describe('recipients', () => {
  const chips = (w: Locator, field = 'to') => w.locator(`[data-recipients$=" ${field}"] [data-chip]`);

  test('are found by name and chosen without a mouse', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('dan');
    await expect(mail.getByRole('option')).toHaveCount(1);
    await expect(to(w)).toHaveAttribute('aria-expanded', 'true');
    await mail.keyboard.press('Enter');
    await expect(chips(w)).toHaveText(['Dana Whitlock']);
    // Faster than the suggestions: the first one that would have come.
    await mail.keyboard.type('hann');
    await mail.keyboard.press('Tab');
    await expect(chips(w)).toHaveText(['Dana Whitlock', 'Hanna Weiss']);
    // Who is there already is not offered again.
    await mail.keyboard.type('dana');
    await mail.waitForTimeout(150);
    await expect(mail.getByRole('option')).toHaveCount(0);
  });

  test('a pasted list becomes one of each', async ({ mail }) => {
    const w = await compose(mail);
    await paste(to(w), { 'text/plain': 'Ann <a@x.example>, b@y.example; "Doe, J" <c@z.example>\nmailto:d@w.example' });
    await expect(chips(w)).toHaveText(['Ann', 'b@y.example', 'Doe, J', 'd@w.example']);
    await expect(to(w)).toBeFocused();
    await expect(to(w)).toHaveValue('');
  });

  test('Backspace selects the last one, then removes it', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('a@x.example,b@y.example,');
    await expect(chips(w)).toHaveCount(2);
    await mail.keyboard.press('Backspace');
    await expect(chips(w)).toHaveCount(2);
    await expect(chips(w).last()).toBeFocused();
    await mail.keyboard.press('Backspace');
    await expect(chips(w)).toHaveText(['a@x.example']);
    await expect(to(w)).toBeFocused();
  });

  test('are changed by a double click, and moved with the keyboard and the mouse', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('a@x.example,b@y.example,');
    await chips(w).first().dblclick();
    await expect(to(w)).toHaveValue('a@x.example');
    await mail.keyboard.type('ann@x.example');
    await mail.keyboard.press('Enter');
    await expect(chips(w)).toHaveText(['ann@x.example', 'b@y.example']);
    // From To to Cc.
    await chips(w).first().click();
    await mail.keyboard.press('Alt+ArrowDown');
    await expect(chips(w, 'cc')).toHaveText(['ann@x.example']);
    await expect(chips(w)).toHaveText(['b@y.example']);
    // And back, dragged in front of the other one.
    const from = (await chips(w, 'cc').first().boundingBox())!;
    const before = (await chips(w).first().boundingBox())!;
    await mail.mouse.move(from.x + 10, from.y + 8);
    await mail.mouse.down();
    await mail.mouse.move(from.x + 30, from.y - 8);
    await mail.mouse.move(before.x + 3, before.y + 8);
    await mail.mouse.up();
    await expect(chips(w)).toHaveText(['ann@x.example', 'b@y.example']);
  });

  test('one that is being corrected is not lost when the message is closed', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('a@x.example,b@y.example,');
    await chips(w).first().click();
    await mail.keyboard.press('F2');
    await expect(to(w)).toHaveValue('a@x.example');
    // Programs that help with reading and pointing press a button without giving it the keyboard first.
    await w.getByRole('button', { name: 'Save and close' }).evaluate((b: HTMLElement) => b.click());
    await expect(windows(mail)).toHaveCount(0);
    await expect.poll(async () => (await saves(mail)).at(-1)?.to.map((a) => a.email)).toEqual(['a@x.example', 'b@y.example']);
  });

  test('nothing moves under the pointer while one is carried to another field', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('ann@x.example,b@y.example,a.rather.long.address@of-a-company.example,another.long.address@of-a-company.example,');
    // With a recipient selected, too: this is not the key for copying.
    await chips(w).first().click();
    await mail.keyboard.press('Control+Shift+c');
    const cc = w.locator('[data-recipients$=" cc"]');
    await expect(cc.getByRole('combobox')).toBeFocused();
    await expect(w.getByRole('button', { name: 'and 1 more' })).toBeVisible();
    const place = (await cc.boundingBox())!;
    // All fields appear, and the list would unfold.
    const carried = (await chips(w).last().textContent())!.trim();
    const last = (await chips(w).last().boundingBox())!;
    await mail.mouse.move(last.x + 10, last.y + 8);
    await mail.mouse.down();
    await mail.mouse.move(last.x + 30, last.y + 12);
    await expect(w.locator('[data-recipients$=" bcc"]')).toBeVisible();
    expect(await cc.boundingBox()).toEqual(place);
    await mail.mouse.move(place.x + 200, place.y + 12);
    await mail.mouse.up();
    await expect(chips(w, 'cc')).toHaveText([carried]);
  });

  test('a wrong address is named and keeps the message here', async ({ mail }) => {
    const w = await compose(mail);
    await mail.keyboard.type('ann');
    await mail.keyboard.press('Tab');
    await expect(w.getByText('“ann” is not an address: it has no @.')).toBeVisible();
    await subject(w).fill('Hello');
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByRole('alert')).toHaveText('“ann” is not an address: it has no @.');
    expect(await sent(mail)).toEqual([]);
    await expect(to(w)).toBeFocused();
  });

  test('addresses in other scripts work, and many are counted', async ({ mail }) => {
    const w = await compose(mail);
    const many = ['用户@例子.广告', 'δοκιμή@παράδειγμα.example', ...Array.from({ length: 28 }, (_, i) => `person.number.${i}@example.org`)];
    await paste(to(w), { 'text/plain': many.join(', ') });
    await expect(chips(w)).toHaveCount(30);
    await expect(w.getByText(/is not an address/)).toHaveCount(0);
    await subject(w).focus();
    const rest = w.getByRole('button', { name: /^and \d+ more$/ });
    await expect(rest).toBeVisible();
    await rest.click();
    await expect(chips(w)).toHaveCount(30);
    await subject(w).fill('To many');
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]!.draft.to.map((a) => a.email)).toEqual(many);
  });

  test('the only one in a line can be corrected, and the line stays while it is empty', async ({ mail }) => {
    const w = await reply(mail, 'Harbour chart, second proof', 'a');
    await expect(chips(w, 'cc')).toHaveText(['Hanna Weiss']);
    await chips(w, 'cc').first().dblclick();
    const cc = w.getByRole('combobox', { name: 'Cc', exact: true });
    await expect(cc).toBeFocused();
    await cc.fill('hanna@weiss.example');
    await cc.press('Enter');
    await expect(chips(w, 'cc')).toHaveText(['hanna@weiss.example']);
    // Without a mouse, writing goes on where it was.
    await mail.keyboard.press('Backspace');
    await mail.keyboard.press('Backspace');
    await expect(chips(w, 'cc')).toHaveCount(0);
    await expect(cc).toBeFocused();
    await mail.keyboard.type('nora@old.example,');
    await expect(chips(w, 'cc')).toHaveText(['nora@old.example']);
  });
});

test.describe('the sender', () => {
  const from = (w: Locator) => w.getByRole('button', { name: /^From / });

  test('brings signature and account along', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    await mail.keyboard.type('Hello');
    await mail.keyboard.press('Control+Shift+f');
    await mail.getByRole('menuitemradio', { name: /tidewater/ }).or(mail.getByRole('menuitem', { name: /tidewater/ })).or(mail.getByRole('menuitemcheckbox', { name: /tidewater/ })).first().click();
    await expect(from(w)).toContainText('robin.okafor@tidewater.example');
    // With a blank line in between, and the cursor still where it was.
    const lines = () => text(w).evaluate((el) => [...el.children].map((c) => c.textContent));
    await expect.poll(lines).toEqual(['Hello', '', 'Robin OkaforTidewater Cartography']);
    await mail.keyboard.type(' there');
    await expect.poll(lines).toEqual(['Hello there', '', 'Robin OkaforTidewater Cartography']);
    await expect.poll(async () => (await saves(mail)).at(-1)?.account_id).toBe(2);
    // One that was changed by hand is only replaced after a question.
    await text(w).getByText('Tidewater Cartography').click();
    await mail.keyboard.press('End');
    await mail.keyboard.type(', Harbour Office');
    await from(w).click();
    await mail.getByText('robin@okafor.example').last().click();
    await mail.getByRole('dialog', { name: 'Replace your signature?' }).getByRole('button', { name: 'Keep' }).click();
    await expect(from(w)).toContainText('robin@okafor.example');
    await expect(text(w)).toContainText('Harbour Office');
    await expect(text(w)).toContainText('Hello');
  });

  test('brings its signature to plain text as well, and takes it away again', async ({ mail }) => {
    const w = await compose(mail);
    await w.getByRole('button', { name: 'More options' }).click();
    await mail.getByText('Plain text', { exact: true }).click();
    await mail.keyboard.type('Hello');
    await from(w).click();
    await mail.getByText('robin.okafor@tidewater.example').last().click();
    await expect(text(w)).toHaveValue('Hello\n\nRobin Okafor\nTidewater Cartography');
    await from(w).click();
    await mail.getByText('robin@okafor.example').last().click();
    await expect.poll(async () => (await text(w).inputValue()).trimEnd()).toBe('Hello');
  });

  test('signs below what is written, wherever somebody clicks to begin', async ({ mail }) => {
    const w = await reply(mail, 'Harbour chart, second proof');
    await expect(text(w)).toContainText('Tidewater Cartography');
    const lines = () => text(w).evaluate((el) => [...el.children].map((c) => c.textContent));
    expect(await lines()).toEqual(['', '', 'Robin OkaforTidewater Cartography']);
    // The empty space below the signature is the largest part of the window.
    const at = (await text(w).boundingBox())!;
    await mail.mouse.click(at.x + at.width / 2, at.y + at.height - 4);
    await mail.keyboard.type('Go ahead');
    expect(await lines()).toEqual(['Go ahead', '', 'Robin OkaforTidewater Cartography']);
    await mail.mouse.click(at.x + at.width / 2, at.y + at.height - 4);
    await mail.keyboard.type(' today');
    expect(await lines()).toEqual(['Go ahead today', '', 'Robin OkaforTidewater Cartography']);
    // The signature can still be changed.
    await text(w).getByText('Tidewater Cartography').click();
    await mail.keyboard.press('End');
    await mail.keyboard.type(', Harbour Office');
    expect((await lines())[2]).toBe('Robin OkaforTidewater Cartography, Harbour Office');
  });

  test('is the address that was written to', async ({ mail }) => {
    const w = await reply(mail, 'Harbour chart, second proof');
    await expect(from(w)).toContainText('robin.okafor@tidewater.example');
    // Writing starts above the signature.
    await mail.keyboard.type('Go ahead');
    const lines = (await text(w).innerText()).split('\n').filter((l) => l.trim() !== '');
    expect(lines[0]).toBe('Go ahead');
    expect(lines).toContain('Tidewater Cartography');
  });
});

test.describe('the text', () => {
  /** Without the marks that only help the cursor, and with ordinary spaces. */
  const html = (w: Locator) => text(w).evaluate((el) => el.innerHTML.replace(/\u200b/g, '').replace(/&nbsp;/g, ' '));
  async function writing(page: Page): Promise<Locator> {
    const w = await compose(page);
    await text(w).click();
    return w;
  }
  const pressed = (w: Locator, name: string) => w.getByRole('button', { name, exact: true });

  test('formats with keys, and the buttons follow the cursor', async ({ mail }) => {
    const w = await writing(mail);
    await mail.keyboard.type('plain ');
    await mail.keyboard.press('Control+b');
    await expect(pressed(w, 'Bold')).toHaveAttribute('aria-pressed', 'true');
    await mail.keyboard.type('bold');
    // Switched off, it stays off on the next line as well.
    await mail.keyboard.press('Control+b');
    await expect(pressed(w, 'Bold')).toHaveAttribute('aria-pressed', 'false');
    await mail.keyboard.press('Enter');
    await expect(pressed(w, 'Bold')).toHaveAttribute('aria-pressed', 'false');
    await mail.keyboard.type('next');
    expect(await html(w)).toBe('<div dir="auto">plain <b>bold</b></div><div dir="auto">next</div>');
    await mail.keyboard.press('ArrowUp');
    await mail.keyboard.press('End');
    await mail.keyboard.press('ArrowLeft');
    await expect(pressed(w, 'Bold')).toHaveAttribute('aria-pressed', 'true');
    for (const [keys, name] of [['Control+i', 'Italic'], ['Control+u', 'Underline'], ['Control+Shift+x', 'Strikethrough'], ['Control+Shift+Digit8', 'Bulleted list'], ['Control+Shift+Digit7', 'Numbered list']] as const) {
      await mail.keyboard.press(keys);
      await expect(pressed(w, name)).toHaveAttribute('aria-pressed', 'true');
    }
    await mail.keyboard.press('Control+Shift+Digit7');
    await expect(pressed(w, 'Numbered list')).toHaveAttribute('aria-pressed', 'false');
    await mail.keyboard.press('Control+z');
    await expect(pressed(w, 'Numbered list')).toHaveAttribute('aria-pressed', 'true');
  });

  test('the toolbar works without a mouse, folds when narrow, and can be hidden', async ({ mail }) => {
    const w = await writing(mail);
    await mail.keyboard.type('word');
    const bar = w.getByRole('toolbar', { name: 'Formatting' });
    // At once, before the browser has told anybody what is selected.
    await pressed(w, 'Undo').evaluate((button) => { document.execCommand('selectAll'); button.focus(); });
    for (let i = 0; i < 3; i++) await mail.keyboard.press('ArrowRight');
    await expect(pressed(w, 'Italic')).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(text(w)).toBeFocused();
    expect(await html(w)).toContain('<i>word</i>');
    // What does not fit is in a menu.
    await expect(pressed(w, 'Code')).toHaveCount(0);
    await bar.getByRole('button', { name: 'More formatting' }).click();
    await mail.getByRole('menuitem', { name: /^Align/ }).click();
    await mail.getByRole('menuitemcheckbox', { name: 'Centre' }).or(mail.getByRole('menuitemradio', { name: 'Centre' })).or(mail.getByRole('menuitem', { name: 'Centre' })).first().click();
    expect(await html(w)).toContain('text-align: center');
    await w.getByRole('button', { name: 'Formatting', exact: true }).click();
    await expect(bar).toHaveCount(0);
    await mail.keyboard.press('Escape');
    await compose(mail);
    await expect(bar).toHaveCount(0);
  });

  test('font, size and colours', async ({ mail }) => {
    const w = await writing(mail);
    await mail.keyboard.type('word');
    await mail.keyboard.press('Control+a');
    await expect(pressed(w, 'Font')).toHaveAttribute('aria-expanded', 'false');
    await pressed(w, 'Font').click();
    await expect(pressed(w, 'Font')).toHaveAttribute('aria-expanded', 'true');
    await mail.getByText('Serif', { exact: true }).click();
    await pressed(w, 'Size').click();
    await mail.getByText('Large', { exact: true }).click();
    await pressed(w, 'Text colour').click();
    await expect(pressed(w, 'Text colour')).toHaveAttribute('aria-expanded', 'true');
    await mail.getByRole('button', { name: 'Blue', exact: true }).click();
    await expect(pressed(w, 'Text colour')).toHaveAttribute('aria-expanded', 'false');
    const made = await html(w);
    expect(made).toMatch(/font-family: Georgia/);
    expect(made).toMatch(/font-size: 18px/);
    expect(made).toContain('color: #2a72d4');
    await expect(pressed(w, 'Font')).toHaveAttribute('aria-pressed', 'true');
    await mail.keyboard.press('Control+a');
    await mail.keyboard.press('Control+\\');
    expect(await html(w)).toBe('<div dir="auto">word</div>');
  });

  test('font, size, colours and code without a mouse, with the toolbar hidden', async ({ mail }) => {
    const w = await writing(mail);
    await w.getByRole('button', { name: 'Formatting', exact: true }).click();
    await expect(w.getByRole('toolbar', { name: 'Formatting' })).toHaveCount(0);
    await text(w).focus();
    await mail.keyboard.type('word');
    await mail.keyboard.press('Control+a');
    await mail.keyboard.press('Control+Shift+Digit6');
    await expect.poll(() => html(w)).toMatch(/font-family: Georgia/);
    await mail.keyboard.press('Control+Shift+Digit5');
    await expect.poll(() => html(w)).not.toMatch(/font-family/);
    await mail.keyboard.press('Control+Shift+Equal');
    await mail.keyboard.press('Control+Shift+Equal');
    await expect.poll(() => html(w)).toMatch(/font-size: 26px/);
    await mail.keyboard.press('Control+Shift+Minus');
    await expect.poll(() => html(w)).toMatch(/font-size: 18px/);
    await mail.keyboard.press('Control+Shift+t');
    const colours = mail.getByRole('dialog', { name: 'Text colour' });
    await expect(colours.getByRole('button', { name: 'Red' })).toBeFocused();
    for (const key of ['ArrowDown', 'ArrowRight', 'ArrowRight', 'ArrowUp']) await mail.keyboard.press(key);
    await expect(colours.getByRole('button', { name: 'Brown' })).toBeFocused();
    // The toolbar follows with the next picture, and that can take a while. The menu does not wait for it.
    await mail.evaluate(() => { const next = window.requestAnimationFrame.bind(window); window.requestAnimationFrame = (f) => next(() => setTimeout(() => f(performance.now()), 300)); });
    await mail.keyboard.press('Enter');
    await expect(colours).toHaveCount(0);
    await expect(text(w)).toBeFocused();
    await expect.poll(() => html(w)).toContain('color: #946a00');
    // Opened again, it begins with the one that is there.
    await mail.keyboard.press('Control+Shift+t');
    await expect(colours.getByRole('button', { name: 'Brown' })).toBeFocused();
    await mail.keyboard.press('Escape');
    await mail.keyboard.press('Control+Shift+h');
    await mail.getByRole('dialog', { name: 'Highlight' }).getByRole('button', { name: 'Yellow' }).press('Enter');
    await expect.poll(() => html(w)).toContain('background-color: #fff3a3');
    await mail.keyboard.press('Control+\\');
    await mail.keyboard.press('Control+e');
    await expect.poll(() => html(w)).toBe('<div dir="auto"><code>word</code></div>');
  });

  test('links are made, changed and taken away', async ({ mail }) => {
    const w = await writing(mail);
    await mail.keyboard.type('See the chart');
    for (let i = 0; i < 5; i++) await mail.keyboard.press('Shift+ArrowLeft');
    await mail.keyboard.press('Control+k');
    const dialog = mail.getByRole('dialog', { name: /link/i });
    await expect(dialog.getByLabel('Text')).toHaveValue('chart');
    // The text is there already, so the keyboard is where the address goes.
    await expect(dialog.getByLabel('Address')).toBeFocused();
    await mail.keyboard.type('example.org/chart');
    await mail.keyboard.press('Enter');
    await expect(dialog).toHaveCount(0);
    await expect(text(w)).toBeFocused();
    // Writing goes on behind the link, not in it.
    await mail.keyboard.type(' now');
    expect(await html(w)).toBe('<div dir="auto">See the <a href="https://example.org/chart">chart</a> now</div>');
    // With the cursor in it: change, then remove.
    for (let i = 0; i < 6; i++) await mail.keyboard.press('ArrowLeft');
    await mail.keyboard.press('Control+k');
    await expect(dialog.getByLabel('Address')).toHaveValue('https://example.org/chart');
    await dialog.getByLabel('Address').fill('javascript:alert(1)');
    await mail.keyboard.press('Enter');
    await expect(dialog.getByRole('alert')).toBeVisible();
    await dialog.getByLabel('Address').fill('hanna@weiss-druck.example');
    await mail.keyboard.press('Enter');
    await expect(text(w).getByRole('link', { name: 'chart' })).toHaveAttribute('href', 'mailto:hanna@weiss-druck.example');
    await mail.keyboard.press('ArrowLeft');
    await w.getByRole('group', { name: 'Link' }).getByRole('button', { name: 'Remove' }).click();
    // The cursor stays where it was.
    await mail.keyboard.type('X');
    expect(await html(w)).toBe('<div dir="auto">See the charXt now</div>');
  });

  test('hostile HTML from the clipboard does nothing', async ({ mail }) => {
    await mail.evaluate(() => { (window as unknown as { hit: number }).hit = 0; });
    const requests: string[] = [];
    mail.on('request', (r) => { if (/evil/.test(r.url())) requests.push(r.url()); });
    const w = await writing(mail);
    await paste(text(w), { 'text/html': `<p style="position:fixed;inset:0;background:url(https://evil.example/a);color:red">Hello<img src=x onerror="hit=1"><img src="https://evil.example/pixel.gif">
      <script>hit=2</script><svg onload="hit=3"><a xlink:href="javascript:hit=4">x</a></svg><iframe src="https://evil.example"></iframe><a href="javascript:hit=5">click</a><a href="https://good.example">good</a>
      <form action="https://evil.example"><input name="password"><button>Sign in</button></form><style>*{display:none}</style><math><mtext><table><mglyph><style><img src=x onerror="hit=6"></style></mglyph></table></mtext></math></p>`, 'text/plain': 'Hello' });
    await expect(text(w)).toContainText('Hello');
    await mail.waitForTimeout(300);
    const made = await html(w);
    expect(made).not.toMatch(/script|onerror|onload|javascript|evil|iframe|<form|<input|<button|<style|<svg|<math|position|url\(/i);
    expect(made).toContain('https://good.example');
    expect(await mail.evaluate(() => (window as unknown as { hit: number }).hit)).toBe(0);
    expect(requests).toEqual([]);
    await expect.poll(async () => (await saves(mail)).length).toBeGreaterThan(0);
    expect((await saves(mail)).at(-1)!.html).not.toMatch(/evil|javascript|onerror/i);
    // The pasted form is gone, but the window around it is not.
    await expect(send(w)).toBeVisible();
  });

  test('a table from a spreadsheet looks as it did there', async ({ mail }) => {
    const w = await writing(mail);
    // The style sheet says what the cells look like. Without it, "12" and "1,200.50" stand next to each other as "121,200.50".
    await paste(text(w), { 'text/plain': 'Ship\tCrew\tCost', 'text/html': `<html xmlns:x="urn:schemas-microsoft-com:office:excel"><head><meta name=Generator content="Microsoft Excel 15"><style><!--table {mso-displayed-decimal-separator:"\\,";}
      .xl65 {color:white;font-weight:700;background:#4472C4;mso-pattern:black none;} .xl66 {mso-number-format:"\\#\\,\\#\\#0\\.00";text-align:right;border-bottom:.5pt solid #ff0000;} td {padding-top:1px;padding-right:1px;padding-left:1px;color:black;font-size:11.0pt;font-family:Calibri, sans-serif;white-space:nowrap;} .xl67 {display:none} --></style></head>
      <body><table border=0 cellpadding=0 cellspacing=0 width=192 style='border-collapse:collapse;width:144pt'><!--StartFragment--><col width=64 span=3 style='width:48pt'><tr height=20><td class=xl65>Ship</td><td class=xl65>Crew</td><td class=xl65>Cost</td></tr><tr><td>Anna</td><td align=right>12</td><td class=xl66>1,200.50</td></tr><tr style='display:none'><td>Secret</td><td>1</td><td>2</td></tr><!--EndFragment--></table></body></html>` });
    const cell = text(w).getByRole('cell', { name: '1,200.50' });
    await expect(cell).toHaveCSS('text-align', 'right');
    await expect(cell).toHaveCSS('white-space', 'nowrap');
    await expect(cell).toHaveCSS('border-bottom-color', 'rgb(255, 0, 0)');
    await expect(text(w).getByRole('cell', { name: 'Ship' })).toHaveCSS('background-color', 'rgb(68, 114, 196)');
    await expect(text(w).getByRole('cell', { name: 'Ship' })).toHaveCSS('font-weight', '700');
    await expect(text(w).locator('col')).toHaveAttribute('span', '3');
    await expect(text(w)).not.toContainText('Secret');
    // The usual font of that program is not the one of the message.
    const made = await html(w);
    expect(made).not.toMatch(/Calibri|11pt|color: black/);
    expect(made).toMatch(/<td align="right" style="[^"]*padding-right: 1px[^"]*"[^>]*>12</);
  });

  test('a list from Word becomes a list', async ({ mail }) => {
    const w = await writing(mail);
    const line = (level: number, mark: string, words: string) => `<p class=MsoListParagraphCxSpMiddle style='margin-left:36.0pt;text-indent:-18.0pt;mso-list:l0 level${level} lfo1'><![if !supportLists]><span style='font-family:Symbol;mso-fareast-font-family:Symbol'><span style='mso-list:Ignore'>${mark}<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp;&nbsp; </span></span></span><![endif]>${words}<o:p></o:p></p>\n`;
    await paste(text(w), { 'text/plain': 'x', 'text/html': `<html xmlns:w="urn:schemas-microsoft-com:office:word"><head><style><!-- p.MsoNormal {margin-top:0cm;margin-bottom:8.0pt;font-size:11.0pt;font-family:"Calibri",sans-serif;} --></style></head><body><!--StartFragment--><p class=MsoNormal>We need:<o:p></o:p></p>
      ${line(1, '·', 'Harbour <b>fees</b>')}${line(2, 'o', 'for May')}${line(1, '·', 'Fuel')}<p class=MsoNormal>In this order:</p>${line(1, '3.', 'Third')}${line(1, '4.', 'Fourth')}<!--EndFragment--></body></html>` });
    await expect(text(w)).toContainText('Fourth');
    expect((await html(w)).replace(/ (?:dir|style)="[^"]*"/g, '')).toMatch(new RegExp('<p>We need:</p>\\s*<ul><li><div>Harbour <b>fees</b></div><ul><li>for May</li></ul></li><li>Fuel</li></ul>\\s*<p>In this order:</p>\\s*<ol start="3"><li>Third</li><li>Fourth</li></ol>'));
  });

  test('pictures of a web page do not come along, and that is said', async ({ mail }) => {
    const w = await writing(mail);
    await paste(text(w), { 'text/plain': 'Tide table', 'text/html': '<p>Tide table <img src="https://tides.example/map.png" alt="Map" width="300"><img src="https://tides.example/seen.gif" width="1" height="1"></p>' });
    await expect(toast(mail)).toContainText('A picture could not be copied along.');
    await expect(text(w).locator('img')).toHaveCount(0);
    await expect(text(w)).toContainText('Tide table');
  });

  test('plain text and back, with a warning before something is lost', async ({ mail }) => {
    const w = await writing(mail);
    await mail.keyboard.type('One ');
    await mail.keyboard.press('Control+b');
    await mail.keyboard.type('two');
    await mail.keyboard.press('Control+b');
    await mail.keyboard.press('Enter');
    await mail.keyboard.type('Three');
    const change = async () => { await w.getByRole('button', { name: 'More options' }).click(); await mail.getByText('Plain text', { exact: true }).click(); };
    await change();
    const ask = mail.getByRole('dialog', { name: 'Remove all formatting?' });
    await ask.getByRole('button', { name: 'Cancel' }).click();
    expect(await html(w)).toContain('<b>two</b>');
    await change();
    await ask.getByRole('button', { name: 'Remove formatting' }).click();
    await expect(text(w)).toHaveValue('One two\nThree');
    await expect(w.getByRole('toolbar')).toHaveCount(0);
    await text(w).press('End');
    await mail.keyboard.type(' <b>');
    await expect.poll(async () => (await saves(mail)).at(-1)?.plain_text).toBe(true);
    // Nothing to lose on the way back, so no question.
    await change();
    await expect(text(w)).toHaveText('One twoThree <b>');
    expect(await html(w)).not.toContain('<b>two');
  });

  test('its keys leave the text alone while the subject is written', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    await mail.keyboard.type('plain');
    await subject(w).fill('Plan');
    for (const key of ['Control+b', 'Control+Shift+7', 'Control+]']) await mail.keyboard.press(key);
    await mail.keyboard.type('!');
    await expect(subject(w)).toHaveValue('Plan!');
    await expect(text(w).locator('b, ol, [style]')).toHaveCount(0);
    // This one makes links in the text. Here it does what it does everywhere else.
    await mail.keyboard.press('Control+k');
    await expect(mail.getByRole('dialog', { name: 'Command palette' })).toBeVisible();
    await mail.keyboard.press('Escape');
    await expect(subject(w)).toBeFocused();
    // The others mean the message, wherever in it the cursor is.
    await mail.keyboard.press('Control+Shift+c');
    await expect(w.getByRole('combobox', { name: 'Cc', exact: true })).toBeFocused();
  });

  test('emoji are found by name and go where the cursor is', async ({ mail }) => {
    const w = await writing(mail);
    await mail.keyboard.type('Well done ');
    await mail.keyboard.press('Control+Shift+Digit2');
    await expect(mail.getByRole('combobox', { name: 'Search emoji' })).toBeFocused();
    await mail.keyboard.type('party pop');
    await expect(mail.getByRole('option', { name: 'party popper' })).toHaveAttribute('aria-selected', 'true');
    await mail.keyboard.press('Enter');
    await expect(text(w)).toBeFocused();
    await mail.keyboard.type(' today');
    await expect(text(w)).toHaveText('Well done \u{1F389} today');
    await mail.keyboard.press('Control+Shift+Digit2');
    await expect(mail.getByRole('group', { name: 'Used last' }).getByRole('option')).toHaveCount(1);
  });

  test('emoji go into the subject if the cursor was there, from the keys and from the button', async ({ mail }) => {
    const w = await writing(mail);
    await mail.keyboard.type('Well done');
    await subject(w).fill('Party on Friday');
    await subject(w).evaluate((e: HTMLInputElement) => e.setSelectionRange(5, 5));
    await mail.keyboard.press('Control+Shift+Digit2');
    await expect(mail.getByRole('combobox', { name: 'Search emoji' })).toBeFocused();
    await mail.keyboard.type('party pop');
    await mail.keyboard.press('Enter');
    await expect(subject(w)).toBeFocused();
    await mail.keyboard.type('!');
    await expect(subject(w)).toHaveValue('Party\u{1F389}! on Friday');
    await w.getByRole('button', { name: 'Emoji', exact: true }).click();
    await mail.getByRole('option', { name: 'party popper' }).first().click();
    await expect(subject(w)).toHaveValue('Party\u{1F389}!\u{1F389} on Friday');
    await expect(text(w)).toHaveText('Well done');
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    expect((await saves(mail)).at(-1)!.subject).toBe('Party\u{1F389}!\u{1F389} on Friday');
  });

  test('typing stays quick in a very long message', async ({ mail }) => {
    const w = await writing(mail);
    const long = Array.from({ length: 1700 }, (_, i) => `<p>Paragraph ${i} of a long report, with <b>some</b> formatting and enough words to fill a line or two of the page.</p>`).join('');
    expect(long.length).toBeGreaterThan(200_000);
    await paste(text(w), { 'text/html': long, 'text/plain': 'x' });
    await expect(text(w)).toContainText('Paragraph 1699');
    await mail.keyboard.press('Control+End');
    const slow = await mail.evaluate(async () => {
      const frame = () => new Promise((done) => requestAnimationFrame(done));
      const spent: number[] = [];
      for (let i = 0; i < 60; i++) {
        const start = performance.now();
        document.execCommand('insertText', false, i % 6 === 5 ? ' ' : 'e');
        spent.push(performance.now() - start);
        await frame();
      }
      return spent.sort((a, b) => a - b);
    });
    // Half of a frame at 60 pictures a second in the middle, and never a visible pause.
    expect(slow[30]!).toBeLessThan(16);
    expect(slow.at(-1)!).toBeLessThan(200);
  });
});

test.describe('the original message', () => {
  test('is folded, and can be taken out and brought back', async ({ mail }) => {
    const w = await reply(mail, 'Saturday?');
    await expect(w.locator('iframe')).toHaveCount(0);
    await w.getByRole('button', { name: 'Show the original message' }).click();
    const frame = w.locator('iframe[title="Original message"]');
    await expect(frame).toBeVisible();
    expect(await frame.getAttribute('sandbox')).not.toContain('allow-scripts');
    await w.getByRole('button', { name: 'Remove', exact: true }).click();
    await expect(frame).toHaveCount(0);
    await expect.poll(async () => (await saves(mail)).at(-1)?.quote_html).toBe(null);
    await mail.locator('.toast').getByRole('button', { name: 'Undo' }).click();
    await expect(w.getByRole('button', { name: 'Show the original message' })).toBeVisible();
  });

  test('can be edited like the rest of the text', async ({ mail }) => {
    const w = await reply(mail, 'Saturday?');
    await expect(text(w)).toBeFocused();
    await mail.keyboard.type('Yes');
    await w.getByRole('button', { name: 'Show the original message' }).click();
    await w.getByRole('button', { name: 'Edit', exact: true }).click();
    await expect(text(w)).toContainText('Ten is good.');
    await expect(w.locator('iframe')).toHaveCount(0);
    await expect.poll(async () => (await saves(mail)).at(-1)?.quote_html).toBe(null);
    const { html } = (await saves(mail)).at(-1)!;
    expect(words(html)).toMatch(/^Yes.*Ten is good/);
  });

  test('a reply becomes a reply to all or a forward with its text', async ({ mail }) => {
    const w = await reply(mail, 'Harbour chart, second proof');
    await mail.keyboard.type('Go ahead');
    const kind = async (name: string) => { await w.getByRole('button', { name: /^Kind of answer/ }).click(); await mail.getByText(name, { exact: true }).last().click(); };
    await kind('Reply to all');
    await expect(w.locator('[data-recipients$=" cc"] [data-chip]')).toHaveText(['Hanna Weiss']);
    await kind('Forward');
    await expect(w.locator('[data-chip]')).toHaveCount(0);
    await expect(text(w)).toContainText('Go ahead');
    await kind('Reply');
    await expect(w.locator('[data-chip]')).toHaveText(['Ines Carvalho']);
    await expect.poll(async () => { const d = (await saves(mail)).at(-1); return d && [d.kind, d.subject, words(d.html).slice(0, 8)]; }).toEqual(['reply', 'Re: Harbour chart, second proof', 'Go ahead']);
  });
});

test.describe('files', () => {
  test('are attached, listed, removed, and tried again', async ({ mail }) => {
    const w = await compose(mail);
    const choose = async (...names: string[]) => {
      const dialog = mail.waitForEvent('filechooser');
      await w.getByRole('button', { name: 'Attach files' }).click();
      await (await dialog).setFiles(names.map((name) => ({ name, mimeType: 'application/pdf', buffer: Buffer.from('%PDF-1.4') })));
    };
    await choose('one.pdf', 'two.pdf');
    await expect(w.getByText('one.pdf')).toBeVisible();
    await w.getByRole('button', { name: 'Remove one.pdf' }).click();
    await expect(w.getByText('one.pdf')).toHaveCount(0);
    await expect.poll(async () => (await saves(mail)).at(-1)?.attachments.map((a) => a.name)).toEqual(['two.pdf']);
    await mail.evaluate(() => window.demo.fail('drafts.attach', { kind: 'quota', message: 'The server accepts messages up to 25 MB.' }));
    await choose('three.pdf');
    await expect(w.getByText('The server accepts messages up to 25 MB.')).toBeVisible();
    // What is missing keeps the message from going out without it.
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Files');
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByText(/“three.pdf” is not attached/)).toBeVisible();
    expect(await sent(mail)).toEqual([]);
    await w.getByRole('button', { name: 'Try again' }).click();
    await expect(w.getByText('The server accepts messages up to 25 MB.')).toHaveCount(0);
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]!.draft.attachments.map((a) => a.name)).toEqual(['two.pdf', 'three.pdf']);
  });

  test('can be seen as soon as they are added, below a long text as well', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).fill('One line of many.\n'.repeat(60));
    await hold(mail);
    await drop(w, [SCAN]);
    await expect(w.getByText('scan.pdf')).toBeInViewport();
    await arrive(mail);
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toBeInViewport();
  });

  test('sending waits for them', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Slow');
    await hold(mail);
    await drop(w, [{ ...SCAN, base64: 'A'.repeat(8_000_000) }]);
    await subject(w).focus();
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByText('Waiting for 1 file…')).toBeVisible();
    expect(await sent(mail)).toEqual([]);
    await arrive(mail);
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]!.draft.attachments.map((a) => a.name)).toEqual(['scan.pdf']);
  });

  test('what is changed while it waits is looked at as well', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Slow');
    await hold(mail);
    await drop(w, [SCAN]);
    await subject(w).focus();
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByText('Waiting for 1 file…')).toBeVisible();
    // Somebody is added, but not completely.
    await w.locator('[data-recipients$=" to"]').click();
    await mail.keyboard.type('hanna@');
    await arrive(mail);
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toBeVisible();
    await expect(w.getByRole('alert')).toContainText('hanna@');
    await expect(send(w)).toBeVisible();
    expect(await sent(mail)).toEqual([]);
  });

  test('sending can be stopped while it waits, and writing goes on', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Not yet');
    await hold(mail);
    await drop(w, [SCAN]);
    await text(w).click();
    await mail.keyboard.press('Control+Enter');
    await w.getByRole('button', { name: 'Stop', exact: true }).click();
    await expect(send(w)).toBeVisible();
    await expect(text(w)).toBeFocused();
    await arrive(mail);
    await expect(w.getByRole('button', { name: 'Remove scan.pdf' })).toBeVisible();
    await mail.waitForTimeout(300);
    expect(await sent(mail)).toEqual([]);
  });

  test('what is thrown away while it waits is not sent', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Not at all');
    await hold(mail);
    await drop(w, [SCAN]);
    await subject(w).focus();
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByText('Waiting for 1 file…')).toBeVisible();
    await mail.keyboard.press('Control+Shift+d');
    await expect(windows(mail)).toHaveCount(0);
    await expect(mail.getByText('Draft discarded')).toBeVisible();
    await arrive(mail);
    await mail.waitForTimeout(300);
    expect(await sent(mail)).toEqual([]);
  });

  /** An answer that waits for its file, and whose conversation was left meanwhile. */
  async function leaving(mail: Page): Promise<void> {
    const w = await reply(mail, 'Saturday?');
    await expect(text(w)).toBeFocused();
    await mail.keyboard.type('Here it is');
    await hold(mail);
    await drop(w, [SCAN]);
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByText('Waiting for 1 file…')).toBeVisible();
    await mail.getByRole('button', { name: /^Back/ }).first().click();
    await expect(row(mail, 'Saturday?')).toBeVisible();
    await expect(windows(mail).getByText('Sending…')).toBeVisible();
  }
  test('an answer that waits for them stays in sight when its conversation is left', async ({ mail }) => {
    await leaving(mail);
    await arrive(mail);
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail)).map((s) => [words(s.draft.html), s.draft.attachments.length])).toEqual([['Here it is', 1]]);
  });

  test('if it cannot be sent then, it says so where the user is now', async ({ mail }) => {
    await leaving(mail);
    await mail.evaluate(() => window.demo.fail('compose.send', { kind: 'storage', message: 'The disk is full.' }));
    await arrive(mail);
    await expect(windows(mail).getByText('Not sent. The disk is full.')).toBeVisible();
    await expect(text(windows(mail))).toContainText('Here it is');
  });

  test('a picture in the text survives being stored and opened again', async ({ mail }) => {
    const w = await compose(mail);
    await subject(w).fill('Picture');
    await text(w).click();
    await mail.keyboard.type('Before');
    await drop(text(w), [{ name: 'dot.png', type: 'image/png', base64: PIXEL }]);
    const picture = text(w).locator('img');
    await expect(picture).toHaveAttribute('src', /^data:image\/png/);
    // It is part of the text, so it is not listed as a file.
    await expect(w.getByText('dot.png')).toHaveCount(0);
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    const stored = (await saves(mail)).at(-1)!;
    expect(stored.attachments).toHaveLength(1);
    const cid = stored.attachments[0]!.content_id!;
    expect(stored.html).toContain(`src="cid:${cid}"`);
    expect(stored.html).not.toContain('data:');
    await subject(w).focus();
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    await mail.getByRole('link', { name: /Drafts/ }).first().click();
    await row(mail, 'Picture').click();
    const again = windows(mail).last();
    await expect(text(again).locator('img')).toHaveAttribute('src', /^data:image\/png/);
    expect(await text(again).locator('img').evaluate((i: HTMLImageElement) => i.naturalWidth)).toBe(10);
    await text(again).click();
    await mail.keyboard.press('Control+End');
    await mail.keyboard.type(' after');
    // It went where it was dropped, between two letters, and is still there.
    await expect.poll(async () => (await saves(mail)).at(-1)?.html).toContain('after');
    const { html } = (await saves(mail)).at(-1)!;
    // Between which two depends on the font.
    expect(html).toMatch(new RegExp(`[a-z]<img [^>]*src="cid:${cid}"[^>]*>[a-z]`, 'i'));
    expect(html.replace(/<[^>]*>/g, '')).toBe('Before after');
  });

  test('a picture below a line stays below it, in the signature as well', async ({ mail }) => {
    const picture = `<img src="data:image/png;base64,${PIXEL}" width="40" height="40">`;
    const [me] = (await rpc(mail, 'app.bootstrap', {})).accounts[0]!.identities;
    await rpc(mail, 'identities.save', { ...me!, signature_html: `<b>Robin</b><br>${picture}<br><a href="https://okafor.example">${picture}</a>` });
    const w = await compose(mail);
    /** Whether each thing is below the one before it. */
    const below = (where: Locator) => where.evaluate((e) => {
      const things = [...e.querySelectorAll('b, i, img')].map((x) => x.getBoundingClientRect());
      return things.slice(1).map((r, i) => r.top >= things[i]!.bottom - 1);
    });
    const signature = text(w).locator('.pr-signature');
    await expect(signature.locator('img')).toHaveCount(2);
    expect(await below(signature)).toEqual([true, true]);
    for (const line of ['p', 'div', 'td']) {
      await text(w).press('Control+Home');
      const inside = `<${line}><i>Harbour</i><br>${picture}<br>${picture}</${line}>`;
      await paste(text(w), { 'text/html': line === 'td' ? `<table><tr>${inside}</tr></table>` : inside });
      await expect(text(w).locator('i')).toHaveCount(1);
      expect(await below(text(w)), line).toEqual([true, true, true, true, true]);
      await mail.keyboard.press('Control+z');
      await expect(text(w).locator('i')).toHaveCount(0);
    }
  });

  test('a pasted picture goes into the text, and is gone with it', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    await text(w).evaluate((el, base64) => {
      const clipboardData = new DataTransfer();
      clipboardData.items.add(new File([Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))], 'image.png', { type: 'image/png' }));
      el.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }));
    }, PIXEL);
    await expect(text(w).locator('img')).toBeVisible();
    await mail.keyboard.press('Backspace');
    await expect(text(w).locator('img')).toHaveCount(0);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('No picture');
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]!.draft.attachments).toEqual([]);
  });

  test('a file on its way is enough to keep an answer', async ({ mail }) => {
    const w = await reply(mail, 'Harbour chart, second proof');
    await hold(mail);
    await drop(w, [SCAN]);
    await expect(w.getByRole('progressbar', { name: 'Attaching scan.pdf' })).toBeVisible();
    // The other kind of answer would take the place of one with nothing in it.
    await mail.getByRole('heading', { name: 'Harbour chart, second proof' }).click();
    await mail.keyboard.press('a');
    await expect(windows(mail)).toHaveCount(2);
    await arrive(mail);
    await expect(windows(mail).first().getByRole('button', { name: 'Remove scan.pdf' })).toBeVisible();
  });

  test('a pasted picture that cannot be attached does not stay in the text as if it were', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    await mail.evaluate(() => window.demo.fail('drafts.attach', { kind: 'quota', message: 'The mailbox is full.' }));
    await paste(text(w), { 'text/html': `<div>Look <img alt="dot" src="data:image/png;base64,${PIXEL}"> here</div>` });
    await expect(w.getByText('The mailbox is full.')).toBeVisible();
    await expect(text(w).locator('img')).toHaveCount(1);
    await w.getByRole('button', { name: 'Remove dot.png' }).click();
    await expect(text(w).locator('img')).toHaveCount(0);
    await expect(text(w)).toHaveText(/Look\s+here/);
  });

  test('a forward keeps the files of the original, and each can be removed', async ({ mail }) => {
    const w = await reply(mail, 'Contract for the archive project', 'f');
    await expect(w.getByText('agreement-draft-3.pdf')).toBeVisible();
    await expect(to(w)).toBeFocused();
    await w.getByRole('button', { name: 'Remove agreement-draft-3.pdf' }).click();
    await expect(w.getByText('agreement-draft-3.pdf')).toHaveCount(0);
  });

  test('come from the dialogs and drops of the desktop shell as paths', async ({ mail }) => {
    await open(mail, '?still&shell#/inbox');
    await expect(mail.getByRole('row').first()).toBeVisible();
    const w = await compose(mail);
    await mail.evaluate(() => { window.demo.choose('/home/robin/Charts/harbour.pdf'); });
    await w.getByRole('button', { name: 'Attach files' }).click();
    await expect(w.getByText('harbour.pdf')).toBeVisible();
    const box = (await w.boundingBox())!;
    await mail.evaluate(([x, y]) => window.demo.drop(['/tmp/tides.csv'], x!, y!), [box.x + 60, box.y + 60]);
    await expect(w.getByText('tides.csv')).toBeVisible();
    // It is shown at once, and attached as soon as the one before it is.
    await expect.poll(async () => (await calls<{ source: unknown }>(mail, 'drafts.attach')).map((c) => c.source)).toEqual([{ type: 'path', path: '/home/robin/Charts/harbour.pdf' }, { type: 'path', path: '/tmp/tides.csv' }]);
  });

  test('a picture from the desktop goes into the text where it is dropped, and elsewhere it is a file', async ({ mail }) => {
    await open(mail, '?still&shell#/inbox');
    await expect(mail.getByRole('row').first()).toBeVisible();
    const w = await compose(mail);
    await text(w).click();
    await mail.keyboard.type('before after');
    const at = await text(w).evaluate((el) => {
      const words = document.createTreeWalker(el, NodeFilter.SHOW_TEXT).nextNode() as Text;
      const range = document.createRange();
      range.setStart(words, 7);
      range.setEnd(words, 8);
      const r = range.getBoundingClientRect();
      return [r.left + 1, r.top + r.height / 2];
    });
    await mail.evaluate(([x, y]) => window.demo.drop(['/home/robin/Charts/harbour.png'], x!, y!), at);
    await expect(text(w).locator('img[alt="harbour.png"]')).toBeVisible();
    expect(await text(w).innerHTML()).toMatch(/before(?: |&nbsp;)<img[^>]*>after/);
    await expect(w.getByRole('button', { name: 'Remove harbour.png' })).toHaveCount(0);
    await expect.poll(async () => (await saves(mail)).at(-1)?.html).toMatch(/before(?: |&nbsp;)<img src="cid:/);
    const box = (await w.boundingBox())!;
    await mail.evaluate(([x, y]) => window.demo.drop(['/home/robin/Charts/river.png'], x!, y!), [box.x + 60, box.y + 60]);
    await expect(w.getByRole('button', { name: 'Remove river.png' })).toBeVisible();
    await expect(text(w).locator('img')).toHaveCount(1);
  });
});

test.describe('security', () => {
  const lock = (w: Locator, state: string) => w.getByRole('button', { name: `Security: ${state}` });
  /** A new message from the address that has a key. */
  async function fromWork(page: Page): Promise<Locator> {
    const w = await compose(page);
    await w.getByRole('button', { name: /^From / }).click();
    await page.getByText('robin.okafor@tidewater.example').last().click();
    await subject(w).fill('Contract');
    await to(w).focus();
    return w;
  }

  test('a message is encrypted as soon as everybody can read it', async ({ mail }) => {
    const w = await fromWork(mail);
    await expect(lock(w, 'Not encrypted')).toBeVisible();
    await mail.keyboard.type('dana.whitlock@oldharbour.example,');
    await expect(lock(w, 'Encrypted')).toBeVisible();
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    // Sent before anything could be shown: the check belongs to sending.
    await fromWork(mail);
    await mail.keyboard.type('kofi@mensah.example');
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail)).map((s) => [s.draft.to[0]!.email, s.draft.encrypt])).toEqual([['kofi@mensah.example', true]]);
  });

  test('a message that was to be signed does not go out without', async ({ mail }) => {
    // From an address without a key. Making one is part of deciding to sign.
    const w = await compose(mail);
    await lock(w, 'Not encrypted').click();
    await mail.getByRole('switch', { name: 'Sign' }).click();
    await expect(lock(w, 'Signed')).toBeVisible();
    await mail.keyboard.press('Escape');
    // The other address has a key as well. Once it is gone, nothing can be signed with it.
    await w.getByRole('button', { name: /^From / }).click();
    await mail.getByText('robin.okafor@tidewater.example').last().click();
    await expect(lock(w, 'Signed')).toBeVisible();
    const setKey = (pgp_key: string | null) => mail.evaluate(async (pgp_key) => {
      const identity = (await window.demo.ask('app.bootstrap', {})).accounts.flatMap((a) => a.identities).find((i) => i.email === 'robin.okafor@tidewater.example')!;
      await window.demo.ask('identities.save', { ...identity, pgp_key });
      return identity.pgp_key;
    }, pgp_key);
    const own = await setKey(null);
    await expect(lock(w, 'Cannot be signed yet')).toBeVisible();
    // Somebody nobody has a key of, or it would be encrypted as well.
    await to(w).fill('yuki@example.net');
    await subject(w).fill('Signed');
    await mail.keyboard.press('Control+Enter');
    const refusal = w.getByText(/Not sent. There is no key for robin.okafor@tidewater.example yet, and signing takes one/);
    await expect(refusal).toBeVisible();
    expect(await sent(mail)).toEqual([]);
    // Once there is one again, for example from the settings, nothing says otherwise.
    await setKey(own);
    await expect(lock(w, 'Signed')).toBeVisible();
    await expect(refusal).toHaveCount(0);
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail)).map((s) => [s.draft.encrypt, s.draft.sign])).toEqual([[false, true]]);
  });

  test('it never goes out in clear by itself', async ({ mail }) => {
    const w = await reply(mail, 'Contract for the archive project');
    await expect(lock(w, 'Encrypted')).toBeVisible();
    await mail.keyboard.type('Fine with me');
    // Somebody without a key joins: it stays closed, and says who it is about.
    await w.locator('[data-recipients$=" to"]').click();
    await mail.keyboard.type('yuki@example.net,');
    await expect(w.getByText('yuki@example.net has no key')).toBeVisible();
    await expect(lock(w, 'Cannot be encrypted yet')).toBeVisible();
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByRole('alert')).toContainText('Not sent. yuki@example.net has no key');
    // What it answers was encrypted, so sending it in clear is not even offered.
    await expect(w.getByRole('button', { name: 'Send unencrypted' })).toHaveCount(0);
    expect(await sent(mail)).toEqual([]);
    // Not after storing and opening again either.
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    expect((await saves(mail)).at(-1)!.encrypt).toBe(true);
    await mail.keyboard.press('Escape');
    await expect(windows(mail)).toHaveCount(0);
    await mail.getByTitle('Continue writing').click();
    const again = windows(mail).last();
    await expect(lock(again, 'Cannot be encrypted yet')).toBeVisible();
    // Without the original it is the user's own text, and the user may decide about that.
    await again.getByRole('button', { name: 'Remove the original' }).click();
    await expect(text(again)).toBeFocused();
    await mail.keyboard.press('Control+Enter');
    await again.getByRole('button', { name: 'Send unencrypted' }).click();
    // The subject was hidden as well. Only the engine knows that, and an answer does not even show it.
    await expect(again.getByRole('alert')).toContainText('Not sent. The subject was encrypted. Change the subject or encrypt this message.');
    await subject(again).fill('About your letter');
    await expect(again.getByRole('alert')).toHaveCount(0);
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail)).map((s) => [s.draft.subject, s.draft.encrypt, s.draft.quote_html])).toEqual([['Re: Contract for the archive project', false, null], ['About your letter', false, null]]);
  });

  test('the original stays protected when it becomes part of the text', async ({ mail }) => {
    const w = await reply(mail, 'Contract for the archive project');
    const encrypt = mail.getByRole('dialog', { name: 'Security of this message' }).getByRole('switch', { name: 'Encrypt' });
    await w.getByRole('button', { name: 'Show the original message' }).click();
    await w.getByRole('button', { name: 'Edit', exact: true }).click();
    await expect(text(w)).toContainText('wrote:');
    await lock(w, 'Encrypted').click();
    await expect(encrypt).toBeChecked();
    await expect(encrypt).toBeDisabled();
    await mail.keyboard.press('Escape');
    // Without formatting it is only some lines that begin with ">".
    await w.getByRole('button', { name: 'More options' }).click();
    await mail.getByRole('menuitemcheckbox', { name: 'Plain text' }).click();
    await mail.getByRole('dialog', { name: 'Remove all formatting?' }).getByRole('button', { name: 'Remove formatting' }).click();
    await expect(text(w)).toHaveValue(/^> /m);
    await lock(w, 'Encrypted').click();
    await expect(encrypt).toBeDisabled();
    await mail.keyboard.press('Escape');
    // Once it is gone, the user may decide again.
    await text(w).fill('Fine with me');
    await expect.poll(async () => words((await saves(mail)).at(-1)?.html ?? '')).toBe('Fine with me');
    await lock(w, 'Encrypted').click();
    await encrypt.click();
    await expect(lock(w, 'Not encrypted')).toBeVisible();
  });

  test('files of an encrypted message do not go out in clear unnoticed', async ({ mail }) => {
    const w = await reply(mail, 'Contract for the archive project', 'f');
    await expect(w.getByRole('button', { name: 'Remove agreement-draft-3.pdf' })).toBeVisible();
    await expect(to(w)).toBeFocused();
    await mail.keyboard.type('yuki@example.net,');
    await w.getByRole('button', { name: 'Remove the original' }).click();
    const ask = mail.getByRole('dialog', { name: 'Send the attached file unencrypted?' });
    // On the way of sending it.
    await mail.keyboard.press('Control+Enter');
    await w.getByRole('button', { name: 'Send unencrypted' }).click();
    await ask.getByRole('button', { name: 'Keep encrypted' }).click();
    await expect(lock(w, 'Cannot be encrypted yet')).toBeVisible();
    expect(await sent(mail)).toEqual([]);
    // And with the switch, which shows what is, not what was pressed.
    await lock(w, 'Cannot be encrypted yet').click();
    const encrypt = mail.getByRole('switch', { name: 'Encrypt' });
    await encrypt.click();
    await ask.getByRole('button', { name: 'Keep encrypted' }).click();
    await expect(encrypt).toBeChecked();
    await expect(encrypt).toBeFocused();
    await encrypt.click();
    await ask.getByRole('button', { name: 'Do not encrypt' }).click();
    await expect(lock(w, 'Not encrypted')).toBeVisible();
  });

  test('a key is looked up where the recipient has mail', async ({ mail }) => {
    // Otherwise the engine does it by itself, for messages that are to be encrypted.
    await mail.evaluate(() => window.demo.settings({ key_lookup: false }));
    const w = await fromWork(mail);
    await mail.keyboard.type('hanna@weiss-druck.example,');
    await lock(w, 'Not encrypted').click();
    await mail.getByRole('switch', { name: 'Encrypt' }).click();
    await mail.keyboard.press('Escape');
    await expect(w.getByText('hanna@weiss-druck.example has no key')).toBeVisible();
    // Sending says the same, until there is one.
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByRole('alert')).toContainText('Not sent. hanna@weiss-druck.example has no key');
    await w.getByRole('button', { name: 'Look up the key' }).click();
    await expect(w.getByText('has no key')).toHaveCount(0);
    await expect(w.getByRole('alert')).toHaveCount(0);
    await expect(lock(w, 'Encrypted')).toBeVisible();
    // The button is gone, and writing goes on.
    await expect(text(w)).toBeFocused();
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]!.draft.encrypt).toBe(true);
  });

  test('a key that is refused while writing stops the message', async ({ mail }) => {
    const w = await fromWork(mail);
    await mail.keyboard.type('dana.whitlock@oldharbour.example,');
    await expect(lock(w, 'Encrypted')).toBeVisible();
    await mail.evaluate(async () => {
      const key = (await window.demo.ask('keys.list', {})).find((k) => k.emails.includes('dana.whitlock@oldharbour.example'))!;
      await window.demo.ask('keys.set_trust', { fingerprint: key.fingerprint, trust: 'rejected' });
    });
    await expect(w.getByText('dana.whitlock@oldharbour.example has no key')).toBeVisible();
    await expect(lock(w, 'Cannot be encrypted yet')).toBeVisible();
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByRole('alert')).toContainText('Not sent.');
    expect(await sent(mail)).toEqual([]);
    await w.getByRole('button', { name: 'Remove the address' }).click();
    await expect(w.locator('[data-chip]')).toHaveCount(0);
  });

  test('a key that its owner has revoked is not said to be missing, and can be looked at', async ({ mail }) => {
    await open(mail, '?full&still');
    const w = await fromWork(mail);
    await mail.keyboard.type('yuki.tanaka@portolano.example,');
    await lock(w, 'Not encrypted').click();
    await mail.getByRole('switch', { name: 'Encrypt' }).click();
    await mail.keyboard.press('Escape');
    await expect(w.getByRole('note')).toContainText('This message cannot be encrypted for yuki.tanaka@portolano.example. The key was revoked by its owner.');
    await w.getByRole('button', { name: 'Show the key' }).click();
    await expect(mail.getByRole('dialog', { name: 'Yuki Tanaka' })).toContainText('The owner has revoked this key');
  });

  test('that somebody has another key now can be seen while writing', async ({ mail }) => {
    await open(mail, '?full&still');
    const w = await fromWork(mail);
    await mail.keyboard.type('kofi@mensah.example,');
    await expect(lock(w, 'Encrypted')).toBeVisible();
    const hint = w.getByRole('note').filter({ hasText: 'Another key has turned up for this address.' });
    await expect(hint).toBeVisible();
    // It says so once, and does not stand in the way.
    await hint.getByRole('button', { name: 'Close' }).click();
    await expect(hint).toHaveCount(0);
    await expect(text(w)).toBeFocused();
    await mail.keyboard.press('Escape');
    await fromWork(mail);
    await mail.keyboard.type('kofi@mensah.example,');
    await hint.getByRole('button', { name: 'Compare the keys' }).click();
    await expect(mail.getByRole('dialog', { name: 'Kofi Mensah' })).toContainText('Mail is encrypted with the other one, not with this one.');
  });

  test('whether everything is encrypted that can be is settled for the address', async ({ mail }) => {
    const w = await fromWork(mail);
    await mail.keyboard.type('dana.whitlock@oldharbour.example,');
    await lock(w, 'Encrypted').click();
    const always = mail.getByRole('switch', { name: 'Always, if possible' });
    await expect(always).toBeChecked();
    await always.click();
    await expect(always).not.toBeChecked();
    await mail.keyboard.press('Escape');
    // This message is not opened by that, and the next one begins as an ordinary one.
    await expect(lock(w, 'Encrypted')).toBeVisible();
    await mail.keyboard.press('Escape');
    const next = await fromWork(mail);
    await mail.keyboard.type('dana.whitlock@oldharbour.example,');
    await lock(next, 'Not encrypted').click();
    await expect(always).toHaveCount(0);
    await mail.getByRole('switch', { name: 'Encrypt' }).click();
    await always.click();
    await expect(always).toBeChecked();
  });

  test('if the keys cannot be checked, it asks', async ({ mail }) => {
    await mail.evaluate(() => window.demo.fail('compose.check_recipients', { kind: 'storage', message: 'The keys cannot be read.' }, 9));
    const w = await fromWork(mail);
    await mail.keyboard.type('dana.whitlock@oldharbour.example');
    await mail.keyboard.press('Control+Enter');
    await expect(w.getByRole('alert')).toContainText('It could not be checked whether this message can be encrypted. The keys cannot be read.');
    expect(await sent(mail)).toEqual([]);
    await mail.evaluate(() => window.demo.fail('compose.check_recipients', { kind: 'storage', message: '' }, 0));
    await w.getByRole('button', { name: 'Try again' }).click();
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail)).map((s) => s.draft.encrypt)).toEqual([true]);
  });

  test('the first key is made on the way, and a backup is offered', async ({ mail }) => {
    const w = await compose(mail);
    await lock(w, 'Not encrypted').focus();
    await mail.keyboard.press('Enter');
    const panel = mail.getByRole('dialog', { name: 'Security of this message' });
    await expect(panel).toContainText('Creates a key for robin@okafor.example first.');
    const encrypt = panel.getByRole('switch', { name: 'Encrypt' });
    await expect(encrypt).toBeFocused();
    // If that fails, the switch must not look as if something was protected.
    await mail.evaluate(() => window.demo.fail('keys.generate', { kind: 'crypto', message: 'Another program uses a key for this address.' }));
    await mail.keyboard.press('Space');
    await expect(panel.getByRole('alert')).toContainText('Another program uses a key for this address.');
    await expect(encrypt).not.toBeChecked();
    await expect(encrypt).toBeFocused();
    await mail.keyboard.press('Space');
    await expect(panel.getByText('Your key is ready. Save a backup.')).toBeVisible();
    await expect(panel).toContainText('Only you and the recipients can read the subject, the text and the files.');
    await mail.evaluate(() => { window.demo.choose('/home/robin/key.asc'); });
    // Straight on with the keyboard.
    await expect(panel.locator('input').first()).toBeFocused();
    await mail.keyboard.type('correct horse battery staple');
    await mail.keyboard.press('Tab');
    const second = panel.locator('input').nth(1);
    await second.fill('correct horse battery staple');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Backup of your key saved')).toBeVisible();
    expect((await calls<{ private: boolean; path: string }>(mail, 'keys.export')).map((c) => [c.private, c.path])).toEqual([[true, '/home/robin/key.asc']]);
    await mail.keyboard.press('Escape');
    await expect(panel).toHaveCount(0);
    await expect(windows(mail)).toHaveCount(1);
    await expect(lock(w, 'Encrypted')).toBeVisible();
  });
});

test.describe('sending', () => {
  const toast = (page: Page) => page.locator('.toast');
  const press = (page: Page) => page.keyboard.press('Control+Enter');

  test('what is said about one message does not disturb writing the next', async ({ mail }) => {
    const first = async () => {
      const w = await compose(mail);
      await to(w).fill('kofi@mensah.example');
      await subject(w).fill('First');
      await press(mail);
      await expect(windows(mail)).toHaveCount(0);
      await expect(toast(mail)).toContainText('Sending');
    };
    await first();
    const w = await compose(mail);
    await text(w).click();
    await mail.keyboard.type('One');
    await toast(mail).getByRole('button', { name: 'Dismiss' }).click();
    await expect(toast(mail)).toHaveCount(0);
    // Anywhere else, these letters would archive or mark mail.
    await mail.keyboard.type(' e');
    await expect(text(w)).toHaveText('One e');
    // The same without a mouse.
    await mail.evaluate(() => window.demo.emit({ type: 'action_failed', account_id: 1, action: { type: 'archive' }, thread_ids: [], error: { kind: 'network', message: 'Something else.' } }));
    await toast(mail).getByRole('button', { name: 'Dismiss' }).focus();
    await mail.keyboard.press('Enter');
    await expect(toast(mail)).toHaveCount(0);
    await expect(text(w)).toBeFocused();
  });

  test('says what is missing, one thing after the other', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    await mail.keyboard.type('The report is attached.');
    await press(mail);
    await expect(w.getByRole('alert')).toHaveText('Add at least one recipient.');
    await expect(to(w)).toBeFocused();
    await mail.keyboard.type('kofi@mensah,');
    await press(mail);
    await expect(w.getByRole('alert')).toContainText('“kofi@mensah”');
    await w.getByRole('button', { name: 'Remove kofi@mensah', exact: true }).click();
    await to(w).fill('kofi@mensah.example');
    await press(mail);
    const nothing = mail.getByRole('dialog', { name: 'Send without a subject?' });
    await nothing.getByRole('button', { name: 'Back' }).click();
    await expect(subject(w)).toBeFocused();
    await mail.keyboard.type('Report');
    await press(mail);
    const forgot = mail.getByRole('dialog', { name: 'Did you forget the file?' });
    await forgot.getByRole('button', { name: 'Back' }).click();
    expect(await sent(mail)).toEqual([]);
    await expect(w).toBeVisible();
    // It is only a question, and a setting.
    await press(mail);
    await forgot.getByRole('button', { name: 'Send without file' }).click();
    await expect(windows(mail)).toHaveCount(0);
    expect(await sent(mail)).toHaveLength(1);
  });

  test('about a forgotten file it only asks if that is wanted', async ({ mail }) => {
    await mail.evaluate(() => window.demo.settings({ attachment_reminder: false }));
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Report');
    await text(w).click();
    await mail.keyboard.type('The report is attached.');
    await press(mail);
    await expect(windows(mail)).toHaveCount(0);
    expect(await sent(mail)).toHaveLength(1);
  });

  test('undo brings the message back as it was, and the conversation with it', async ({ mail }) => {
    const w = await reply(mail, 'Harbour chart, second proof', 'a');
    await mail.keyboard.type('One two three');
    for (let i = 0; i < 6; i++) await mail.keyboard.press('ArrowLeft');
    await mail.keyboard.press('Control+Shift+b');
    await mail.keyboard.type('kofi@mensah.example,');
    await w.getByRole('button', { name: 'More options' }).click();
    await mail.getByText('High priority').click();
    await drop(w, [{ name: 'notes.pdf', type: 'application/pdf', base64: 'JVBERg==' }]);
    await expect(w.getByRole('button', { name: 'Remove notes.pdf' })).toBeVisible();
    await expect(w.getByText('Saved', { exact: true })).toBeVisible();
    // The cursor goes back into the text, where it was.
    await text(w).focus();
    await mail.keyboard.press('Control+Shift+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]).toMatchObject({ archive: true, send_at: null });
    await expect(mail.getByRole('heading', { name: 'Harbour chart, second proof' })).toHaveCount(0);
    await expect(toast(mail)).toContainText(/Sending in \d+ s/);
    await toast(mail).getByRole('button', { name: 'Undo' }).click();
    // Same place, same content.
    await expect(mail.getByRole('heading', { name: 'Harbour chart, second proof' })).toBeVisible();
    const back = windows(mail).last();
    await expect(back).toHaveAttribute('role', 'region');
    await expect(back.locator('[data-recipients$=" to"] [data-chip]')).toHaveText(['Ines Carvalho']);
    await expect(back.locator('[data-recipients$=" cc"] [data-chip]')).toHaveText(['Hanna Weiss']);
    await expect(back.locator('[data-recipients$=" bcc"] [data-chip]')).toHaveText(['kofi@mensah.example']);
    await expect(back.getByRole('button', { name: 'Remove notes.pdf' })).toBeVisible();
    await expect(back.getByRole('button', { name: 'Show the original message' })).toBeVisible();
    await expect(text(back)).toBeFocused();
    await mail.keyboard.type('X');
    await expect(text(back)).toContainText('One twoX three');
    await back.getByRole('button', { name: 'More options' }).click();
    await expect(mail.getByRole('menuitemcheckbox', { name: 'High priority' })).toHaveAttribute('aria-checked', 'true');
    await mail.keyboard.press('Escape');
    await mail.keyboard.press('Escape');
    await mail.getByRole('button', { name: /^Back/ }).first().click();
    await expect(row(mail, 'Harbour chart, second proof')).toBeVisible();
  });

  test('pressing twice sends once', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Once');
    await subject(w).evaluate((el) => { for (let i = 0; i < 3; i++) el.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true, cancelable: true })); });
    await expect(windows(mail)).toHaveCount(0);
    await mail.waitForTimeout(300);
    expect(await sent(mail)).toHaveLength(1);
  });

  test('if it cannot be handed over, everything is still there', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Report');
    await text(w).click();
    await mail.keyboard.type('Every word');
    await mail.evaluate(() => window.demo.fail('compose.send', { kind: 'storage', message: 'The disk is full.', detail: 'SQLITE_FULL' }));
    await press(mail);
    await expect(w.getByRole('alert')).toContainText('Not sent. The disk is full.');
    await expect(text(w)).toHaveText('Every word');
    await expect(w.locator('[data-chip]')).toHaveText(['kofi@mensah.example']);
    // The keyboard is back in the text, so the same key tries again.
    await expect(text(w)).toBeFocused();
    await w.getByRole('button', { name: 'Details' }).click();
    await expect(mail.getByText('SQLITE_FULL')).toBeVisible();
    await mail.keyboard.press('Escape');
    await text(w).focus();
    await press(mail);
    await expect(windows(mail)).toHaveCount(0);
    expect(await sent(mail)).toHaveLength(2);
  });

  test('an answer that has gone out stays open in its conversation', async ({ mail }) => {
    await mail.evaluate(() => window.demo.settings({ undo_send_secs: 0 }));
    await reply(mail, 'Harbour chart, second proof');
    await mail.keyboard.type('The second one is right.');
    await press(mail);
    await expect(windows(mail)).toHaveCount(0);
    await expect(mail.frameLocator('article iframe').last().getByText('The second one is right.')).toBeVisible();
  });

  test('an address that was wrong is corrected in a message to that person only', async ({ mail }) => {
    await mail.evaluate(() => { window.demo.settings({ undo_send_secs: 0 }); window.demo.delivery('rejected'); });
    const w = await compose(mail);
    await mail.keyboard.type('kofi@mensah.example,nora@old.example,');
    await subject(w).fill('Report');
    await text(w).fill('As promised');
    await press(mail);
    const failed = toast(mail).filter({ hasText: 'nora@old.example' });
    await failed.getByRole('button', { name: 'Open' }).click();
    await mail.getByRole('button', { name: 'Correct the address' }).click();
    const again = windows(mail).last();
    await expect(again.locator('[data-chip]')).toHaveText(['nora@old.example']);
    await expect(to(again)).toBeFocused();
    await expect(subject(again)).toHaveValue('Report');
    await expect(text(again)).toContainText('As promised');
  });

  test('what becomes of it: quiet when it works, loud when it does not', async ({ mail }) => {
    await mail.evaluate(() => { window.demo.settings({ undo_send_secs: 1 }); window.demo.delivery('sent', 'failed', 'waiting', 'sent'); });
    const write = async (name: string) => {
      const w = await compose(mail);
      await to(w).fill('kofi@mensah.example');
      await subject(w).fill(name);
      await press(mail);
      await expect(windows(mail)).toHaveCount(0);
    };
    await write('First');
    await expect(toast(mail)).toHaveText(/^Sent/);
    await expect(toast(mail).getByRole('button', { name: 'Undo' })).toHaveCount(0);
    await expect(toast(mail)).toHaveCount(0, { timeout: 5000 });
    await write('Second');
    const failed = toast(mail).filter({ hasText: '“Second” was not sent. The server refused the message.' });
    await expect(failed).toBeVisible();
    await failed.getByRole('button', { name: 'Open' }).click();
    await expect(mail.getByRole('heading', { name: 'Second' })).toBeVisible();
    await mail.getByRole('button', { name: /^Back/ }).first().click();
    await write('Third');
    await expect(toast(mail)).toContainText('“Third” is not sent yet.');
  });

  test('later: at the time that was chosen, and back again', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Tomorrow');
    await w.getByRole('button', { name: 'More ways to send' }).click();
    // Only answers have a conversation to archive.
    await expect(mail.getByRole('menuitem', { name: /archive/ })).toHaveCount(0);
    await mail.getByRole('menuitem', { name: 'Send later…' }).click();
    await mail.getByRole('menu', { name: 'Send later' }).getByRole('menuitem').first().click();
    await expect(windows(mail)).toHaveCount(0);
    const [out] = await sent(mail);
    expect(out!.send_at! * 1000).toBeGreaterThan(Date.now());
    await expect(toast(mail)).toContainText('Will be sent');
    await toast(mail).getByRole('button', { name: 'Undo' }).click();
    await expect(subject(windows(mail).last())).toHaveValue('Tomorrow');
  });

  test('without a time for undo it goes at once', async ({ mail }) => {
    await mail.evaluate(() => window.demo.settings({ undo_send_secs: 0 }));
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Now');
    await press(mail);
    await expect(toast(mail)).toHaveText(/^Sent/);
    await expect(toast(mail).getByRole('button', { name: 'Undo' })).toHaveCount(0);
  });
});

test.describe('and also', () => {
  test('templates are inserted, and made from what is written', async ({ mail }) => {
    const w = await compose(mail);
    await text(w).click();
    const templates = async () => { await w.getByRole('button', { name: 'More options' }).click(); await mail.getByRole('menuitem', { name: 'Templates…' }).click(); };
    await templates();
    // Nothing to save yet.
    await expect(mail.getByRole('menuitem', { name: 'Save this text as a template…' })).toHaveAttribute('aria-disabled', 'true');
    await mail.getByRole('menuitem', { name: 'Proof approved' }).click();
    await expect(text(w)).toContainText('approved');
    await expect(subject(w)).not.toHaveValue('');
    await expect(text(w)).toBeFocused();
    await templates();
    await mail.getByRole('menuitem', { name: 'Save this text as a template…' }).click();
    const ask = mail.getByRole('dialog', { name: 'Save as a template' });
    await ask.getByRole('textbox', { name: 'Name' }).fill('My own');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Template saved')).toBeVisible();
    const [saved] = await calls<{ id: number; name: string; html: string }>(mail, 'templates.save');
    expect(saved).toMatchObject({ id: 0, name: 'My own' });
    expect(saved!.html).not.toContain('pr-signature');
    await templates();
    await expect(mail.getByRole('menuitem', { name: 'My own' })).toBeVisible();
  });

  test('a mailto: link opens a message with what it says', async ({ mail }) => {
    await mail.evaluate(() => window.demo.emit({ type: 'open_composer', from: { type: 'mailto', url: 'mailto:ann@x.example,bob@x.example?cc=carl@x.example&subject=Tide%20tables&body=Line%20one%0D%0ALine%20two' } }));
    const w = windows(mail).last();
    await expect(subject(w)).toHaveValue('Tide tables');
    await expect(w.locator('[data-recipients$=" to"] [data-chip]')).toHaveText(['ann@x.example', 'bob@x.example']);
    await expect(w.locator('[data-recipients$=" cc"] [data-chip]')).toHaveText(['carl@x.example']);
    await expect(text(w)).toContainText('Line one');
    await expect(text(w)).toBeFocused();
  });

  test('a message is sent again with changes, or forwarded as a file', async ({ mail }) => {
    await row(mail, 'Harbour chart, second proof').click();
    await expect(mail.locator('article iframe').last()).toBeVisible();
    const more = mail.locator('article').last().getByRole('button', { name: /^More/ });
    await more.click();
    await mail.getByRole('menuitem', { name: 'Forward as attachment' }).click();
    const w = windows(mail).last();
    await expect(w.getByText(/\.eml$/)).toBeVisible();
    await expect(w.getByRole('button', { name: 'Show the original message' })).toHaveCount(0);
    await mail.keyboard.press('Escape');
    // One of the user's own: the same text to the same people, and no answer to anything.
    await mail.getByRole('link', { name: 'Sent' }).first().click();
    await row(mail, 'Boots').click();
    await expect(mail.locator('article iframe').last()).toBeVisible();
    await more.click();
    await mail.getByRole('menuitem', { name: 'Edit as new' }).click();
    const n = mail.getByRole('dialog', { name: 'Boots' });
    await expect(text(n)).toContainText('with thick socks they should do');
    await expect(n.locator('[data-chip]')).toHaveText(['Amara Okafor']);
    await expect(n.getByRole('button', { name: /^Kind of answer/ })).toHaveCount(0);
  });

  test('receipt and priority are part of the message', async ({ mail }) => {
    const w = await compose(mail);
    await to(w).fill('kofi@mensah.example');
    await subject(w).fill('Important');
    for (const name of ['Ask for a read receipt', 'High priority']) {
      await w.getByRole('button', { name: 'More options' }).click();
      await mail.getByRole('menuitemcheckbox', { name }).click();
    }
    await mail.keyboard.press('Control+Enter');
    await expect(windows(mail)).toHaveCount(0);
    expect((await sent(mail))[0]!.draft).toMatchObject({ request_receipt: true, high_priority: true });
  });

  test('settings decide how a new message begins', async ({ mail }) => {
    await mail.evaluate(() => window.demo.settings({ default_account: 2, compose_plain_text: true }));
    const w = await compose(mail);
    await expect(w.getByRole('button', { name: /^From / })).toContainText('robin.okafor@tidewater.example');
    await expect(w.getByRole('toolbar', { name: 'Formatting' })).toHaveCount(0);
    await expect(text(w)).toHaveValue(/Tidewater Cartography/);
    // Writing starts above the signature here as well.
    await text(w).click({ position: { x: 5, y: 5 } });
    await mail.keyboard.press('Control+Home');
    await mail.keyboard.type('Hello');
    await expect.poll(async () => words((await saves(mail)).at(-1)?.html ?? '')).toMatch(/^Hello.*Tidewater Cartography$/);
    expect((await saves(mail)).at(-1)!.plain_text).toBe(true);
  });

  test('everything works without a mouse', async ({ mail }) => {
    // Written and sent with nothing but keys.
    await mail.keyboard.press('c');
    const w = windows(mail).last();
    await expect(to(w)).toBeFocused();
    await mail.keyboard.type('kofi');
    await mail.keyboard.press('Enter');
    // One key from each line to the next.
    await mail.keyboard.press('Tab');
    await expect(subject(w)).toBeFocused();
    await mail.keyboard.type('By hand');
    await mail.keyboard.press('Control+Shift+c');
    await mail.keyboard.type('dana');
    await mail.keyboard.press('Enter');
    await mail.keyboard.press('Tab');
    await mail.keyboard.press('Tab');
    await expect(text(w)).toBeFocused();
    await mail.keyboard.type('No mouse was needed.');
    // Every control can be reached with Tab, and each has a name.
    const walk = async (key: string) => {
      const stops: string[] = [];
      for (let i = 0; i < 40; i++) {
        await mail.keyboard.press(key);
        const name = await mail.evaluate(() => { const e = document.activeElement as HTMLElement; return e.closest('[data-composer]') ? e.getAttribute('aria-label') || e.textContent?.trim() || (e as HTMLInputElement).labels?.[0]?.textContent || e.tagName : ''; });
        if (name === '') break;
        stops.push(name);
      }
      return stops;
    };
    expect(await walk('Tab')).toEqual(['Send', 'More ways to send', 'Formatting', 'Attach files', 'Link', 'Emoji', 'Security: Not encrypted', 'More options', 'Discard']);
    expect((await walk('Shift+Tab')).slice(8)).toEqual(['Send', 'Undo', 'Message', 'Subject', 'Cc', 'To', 'Bcc', 'From robin@okafor.example', 'Save and close', 'Large window', 'Minimise', 'By hand']);
    // Tab and Enter send it.
    await text(w).focus();
    await mail.keyboard.press('Tab');
    await mail.keyboard.press('Enter');
    await expect(windows(mail)).toHaveCount(0);
    const [out] = await sent(mail);
    expect(out!.draft).toMatchObject({ subject: 'By hand', to: [{ email: 'kofi@mensah.example' }], cc: [{ email: 'dana.whitlock@oldharbour.example' }] });
    expect(words(out!.draft.html)).toBe('No mouse was needed.');
    // And taken back.
    await mail.keyboard.press('z');
    await expect(subject(windows(mail).last())).toHaveValue('By hand');
  });

  test('the shortcuts are in the palette and in the list, and only work in a message', async ({ mail }) => {
    await mail.keyboard.press('Control+Shift+c');
    await expect(windows(mail)).toHaveCount(0);
    await mail.keyboard.press('?');
    await expect(mail.getByRole('dialog').getByText('In a message', { exact: true })).toBeVisible();
    await expect(mail.getByRole('dialog').getByText('Send and archive')).toBeVisible();
    await mail.keyboard.press('Escape');
    const w = await compose(mail);
    await mail.keyboard.press('Control+Shift+p');
    await mail.keyboard.type('strike');
    await expect(mail.getByRole('option', { name: /Strikethrough/ })).toBeVisible();
    await mail.keyboard.press('Escape');
    await expect(w).toBeVisible();
  });
});
