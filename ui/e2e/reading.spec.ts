// The open conversation: what it shows, what it does by itself, and what happens when answers come late or
// things change meanwhile. `?odd` has the mail that is difficult to show or was written to deceive.
import type { Page } from '@playwright/test';
import type { Action } from '../src/lib/ipc/api.gen';
import { expect, open, remotely, row, rpc, test } from './demo';

const network = { kind: 'network', message: 'The server cannot be reached.' } as const;
const article = (page: Page, name: RegExp | string) => page.getByRole('article', { name });
const text = (page: Page, nth = 0) => page.locator('article iframe').nth(nth).contentFrame().locator('body');
/** How often something was done to mail so far. */
const done = (page: Page, type: Action['type']) => page.evaluate((t) => window.demo.calls.filter((c) => c.method === 'actions.apply' && (c.params as { action: Action }).action.type === t).length, type);
const unread = (page: Page, subject: string) => row(page, subject).getByText('Unread,');
async function read(page: Page, subject: string): Promise<void> {
  await row(page, subject).click();
  await expect(page.getByRole('heading', { level: 1, name: subject })).toBeVisible();
}

test.describe('answers that come late', () => {
  test('are for nobody once the conversation is closed', async ({ mail }) => {
    await mail.evaluate(() => window.demo.hold('threads.get'));
    await row(mail, 'Saturday?').click();
    await expect(mail.getByRole('toolbar', { name: 'Conversation', exact: true })).toBeVisible();
    await mail.keyboard.press('u');
    await expect(mail.getByRole('toolbar', { name: 'Conversation', exact: true })).toHaveCount(0);
    await mail.evaluate(() => window.demo.release('threads.get'));
    await mail.waitForTimeout(500);
    expect(await done(mail, 'mark_read')).toBe(0);
    await expect(unread(mail, 'Saturday?')).toBeVisible();
  });

  test('do not mix up what is archived and taken back', async ({ mail }) => {
    await open(mail, '?still&slow');
    await read(mail, 'Harbour chart, second proof');
    await mail.keyboard.press('e');
    await expect(mail.getByText('Conversation archived')).toBeVisible();
    await expect(mail.getByRole('heading', { level: 1, name: 'Harbour chart' })).toHaveCount(0);
    await mail.keyboard.press('z');
    await expect(row(mail, 'Harbour chart, second proof')).toBeVisible();
    // The page fixture has heard of every warning, also of the one about a view that is gone.
    await mail.waitForTimeout(400);
  });

  test('are asked for one after the other, however often something changes', async ({ mail }) => {
    await read(mail, 'Saturday?');
    const asked = () => mail.evaluate(() => window.demo.calls.filter((c) => c.method === 'threads.get').length);
    await mail.waitForTimeout(400);
    await mail.evaluate(() => { window.demo.hold('threads.get'); window.demo.calls = []; });
    for (const type of ['star', 'unstar', 'star'] as const) {
      await remotely(mail, 'Saturday?', { type });
      await mail.waitForTimeout(100);
    }
    expect(await asked()).toBe(1);
    await mail.evaluate(() => window.demo.release('threads.get'));
    await expect(article(mail, /Kofi Mensah/).last().getByRole('button', { name: 'Remove star' })).toBeVisible();
    expect(await asked()).toBe(2);
  });
});

test.describe('marking as read', () => {
  test('happens once, and what the user marks as unread stays so', async ({ mail }) => {
    await read(mail, 'Saturday?');
    const last = article(mail, /Kofi Mensah/).last();
    await expect(last).not.toHaveClass(/unread/);
    expect(await done(mail, 'mark_read')).toBe(1);
    await last.getByRole('button', { name: 'More', exact: true }).click();
    await mail.getByRole('menuitem', { name: 'Mark as unread' }).click();
    await expect(last).toHaveClass(/unread/);
    await mail.waitForTimeout(500);
    await expect(last).toHaveClass(/unread/);
    // Opened again by hand it is read again.
    await last.getByRole('button', { expanded: true }).last().click();
    await last.getByRole('button', { expanded: false }).click();
    await expect(last).not.toHaveClass(/unread/);
  });

  test('is not done again after another device has marked it as unread', async ({ mail }) => {
    await read(mail, 'Saturday?');
    await expect(article(mail, /Kofi Mensah/).last()).not.toHaveClass(/unread/);
    await remotely(mail, 'Saturday?', { type: 'mark_unread' });
    await expect(article(mail, /Kofi Mensah/).last()).toHaveClass(/unread/);
    await mail.waitForTimeout(500);
    expect(await done(mail, 'mark_read')).toBe(1);
  });

  test('also counts messages that are opened with the keyboard', async ({ mail }) => {
    await read(mail, 'Saturday?');
    const last = article(mail, /Kofi Mensah/).last();
    await expect(last).not.toHaveClass(/unread/);
    await remotely(mail, 'Saturday?', { type: 'mark_unread' });
    await expect(last).toHaveClass(/unread/);
    await mail.keyboard.press(':');
    await expect(last.getByRole('button', { expanded: false })).toBeVisible();
    for (const key of ['p', 'n']) await mail.keyboard.press(key);
    await expect(last).not.toHaveClass(/unread/);
  });

  test('waits until somebody is there', async ({ mail }) => {
    await mail.evaluate(() => { document.hasFocus = () => false; });
    await read(mail, 'Saturday?');
    await mail.waitForTimeout(300);
    expect(await done(mail, 'mark_read')).toBe(0);
    await mail.evaluate(() => { document.hasFocus = () => true; window.dispatchEvent(new Event('focus')); });
    await expect.poll(() => done(mail, 'mark_read')).toBe(1);
  });
});

test.describe('a conversation that changes while it is open', () => {
  test('stays on the screen when it cannot be asked for again', async ({ mail }) => {
    await read(mail, 'Saturday?');
    await mail.evaluate((e) => window.demo.fail('threads.get', e), network);
    await remotely(mail, 'Saturday?', { type: 'star' });
    const note = mail.getByRole('note').filter({ hasText: 'This may be out of date.' });
    await expect(note).toContainText('The server cannot be reached.');
    await expect(text(mail)).toContainText('Ten is good.');
    await note.getByRole('button', { name: 'Try again' }).click();
    await expect(note).toHaveCount(0);
  });

  test('says so when it is gone', async ({ mail }) => {
    await read(mail, 'Saturday?');
    await remotely(mail, 'Saturday?', { type: 'trash' });
    await remotely(mail, 'Saturday?', { type: 'delete_forever' });
    await expect(mail.getByRole('heading', { name: 'This conversation is gone' })).toBeVisible();
    await expect(mail.getByRole('button', { name: 'Archive' })).toHaveCount(0);
    await mail.getByRole('button', { name: 'Back to the list' }).last().click();
    await expect(mail.getByRole('row').first()).toBeVisible();
  });

  test('is followed when it becomes part of another one', async ({ mail }) => {
    await read(mail, 'Saturday?');
    await mail.evaluate(() => window.demo.join('Saturday?', 'Boots'));
    await expect(mail.getByRole('heading', { level: 1, name: 'Boots' })).toBeVisible();
    await expect(article(mail, /Kofi Mensah/).last()).toBeVisible();
    // What is done now is done to the one that is there.
    await mail.keyboard.press('s');
    await expect(mail.getByRole('button', { name: 'Remove star' }).first()).toBeVisible();
  });

  test('opens what arrives, and nothing that was there', async ({ mail }) => {
    await read(mail, 'Photos from grandmother’s album');
    await mail.keyboard.press(':');
    await expect(article(mail, /Amara Okafor/).getByRole('button', { expanded: false })).toBeVisible();
    await mail.evaluate(() => window.demo.receive('Photos from grandmother’s album', 'Page twelve is the best one.', { name: 'Amara Okafor', email: 'amara@okafor.example' }));
    await expect(text(mail, 1)).toContainText('Page twelve is the best one.');
    await expect(article(mail, /Amara Okafor/).first().getByRole('button', { expanded: false })).toBeVisible();
  });

  test('says nothing about what arrives where somebody looks', async ({ mail }) => {
    await mail.evaluate(() => window.demo.receive('A short one', 'A few words.'));
    await read(mail, 'A short one');
    await expect.poll(() => done(mail, 'mark_read')).toBe(1);
    await mail.evaluate(() => window.demo.receive('A short one', 'One more.', { name: 'Kofi Mensah', email: 'kofi@example.org' }));
    await expect(text(mail, 1)).toContainText('One more.');
    await expect.poll(() => done(mail, 'mark_read')).toBe(2);
    await expect(mail.getByRole('button', { name: /new message/i })).toHaveCount(0);
  });

  test('can still be left for the next one after it has left the list', async ({ mail }) => {
    await mail.keyboard.press('/');
    await mail.keyboard.type('is:unread');
    await mail.keyboard.press('Enter');
    const subjects: string[] = [];
    for (const n of [0, 1, 2]) subjects.push((await mail.getByRole('row').nth(n).locator('.subject').textContent())!);
    const title = (n: number) => mail.getByRole('heading', { level: 1, name: subjects[n] });
    await mail.getByRole('row').first().click();
    for (const [n, next] of [() => mail.getByRole('button', { name: 'Older', exact: true }).click(), () => mail.keyboard.press('j')].entries()) {
      await expect(title(n)).toBeVisible();
      // Reading it takes it out of the list.
      await expect.poll(() => done(mail, 'mark_read')).toBe(n + 1);
      await mail.waitForTimeout(300);
      await next();
    }
    await expect(title(2)).toBeVisible();
  });
});

test('what lies in the trash can be deleted forever from wherever it was found', async ({ mail }) => {
  await remotely(mail, 'Meter reading received', { type: 'trash' });
  await mail.keyboard.press('/');
  await mail.keyboard.type('in:trash');
  await mail.keyboard.press('Enter');
  await read(mail, 'Meter reading received');
  await mail.getByRole('button', { name: 'Delete forever' }).click();
  await mail.getByRole('dialog').getByRole('button', { name: 'Delete forever' }).click();
  await expect(mail.getByRole('heading', { level: 1, name: 'Meter reading received' })).toHaveCount(0);
  await expect(mail.getByText('This conversation is gone')).toHaveCount(0);
  await expect(mail.getByRole('row').filter({ hasText: 'Meter reading received' })).toHaveCount(0);
});

test.describe('the text of a message', () => {
  test('comes by itself as soon as it is on this device', async ({ mail }) => {
    await mail.evaluate(() => window.demo.texts('Saturday?', false));
    await read(mail, 'Saturday?');
    const failure = mail.getByText('The text could not be loaded.');
    await expect(failure).toBeVisible();
    await mail.getByRole('button', { name: 'Try again' }).click();
    await expect(failure).toBeVisible();
    await mail.evaluate(() => window.demo.texts('Saturday?', true));
    await expect(text(mail)).toContainText('Ten is good.');
    await expect(failure).toHaveCount(0);
  });

  test('stays when its pictures cannot be loaded, and that is said', async ({ mail }) => {
    await mail.getByRole('tab', { name: 'Promotions' }).click();
    await read(mail, 'On patience, and a pot of beans');
    await expect(text(mail)).toContainText('Good beans ask for very little.');
    await mail.evaluate((e) => window.demo.fail('messages.body', e, 99), network);
    await mail.getByRole('button', { name: 'Show pictures' }).click();
    await expect(mail.getByText('The server cannot be reached.')).toBeVisible();
    await expect(text(mail)).toContainText('Good beans ask for very little.');
  });
});

/** Opens the demo as it is in WebKit, which does not hold on to what is on the screen. */
async function withoutAnchors(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const supports = CSS.supports.bind(CSS) as (what: string) => boolean;
    CSS.supports = (what: string) => !what.startsWith('overflow-anchor') && supports(what);
  });
  await open(page, '');
  await page.addStyleTag({ content: '.scroll { overflow-anchor: none; }' });
}

test.describe('a message that arrives in the open conversation', () => {
  const ada = { name: 'Ada Lindqvist', email: 'ada@lindqvist.example' };
  async function long(page: Page): Promise<void> {
    await page.evaluate((text) => {
      window.demo.stored({ settings: { mark_read_after: 0 } });
      window.demo.receive('The mooring rope', text);
    }, 'One more thought about it.\n\n'.repeat(40));
    await read(page, 'The mooring rope');
    await expect(text(page)).toContainText('One more thought');
    await expect.poll(() => done(page, 'mark_read')).toBe(1);
  }
  const arrive = (page: Page) => page.evaluate((ada) => window.demo.receive('The mooring rope', 'Take the blue one.', ada), ada);

  test('out of sight is announced, and is not read before somebody has seen it', async ({ mail }) => {
    await long(mail);
    await arrive(mail);
    const hint = mail.getByRole('button', { name: 'New message from Ada' });
    await expect(hint).toBeVisible();
    expect(await done(mail, 'mark_read')).toBe(1);
    await arrive(mail);
    await mail.getByRole('button', { name: '2 new messages' }).click();
    await expect(text(mail, 1)).toHaveText('Take the blue one.');
    await expect(mail.getByRole('button', { name: /new message/i })).toHaveCount(0);
    await expect.poll(() => done(mail, 'mark_read')).toBeGreaterThan(1);
    await expect(article(mail, /Ada Lindqvist/).first()).toBeFocused();
  });

  test('stays in the inbox when the others are put away before anybody has seen it', async ({ mail }) => {
    await long(mail);
    await arrive(mail);
    await expect(mail.getByRole('button', { name: 'New message from Ada' })).toBeVisible();
    await mail.keyboard.press('e');
    await expect(mail.getByText('Conversation archived. The new message stays where it is')).toBeVisible();
    await expect(row(mail, 'The mooring rope')).toContainText('Take the blue one.');
    await expect(unread(mail, 'The mooring rope')).toBeVisible();
    expect(await done(mail, 'mark_read')).toBe(1);
  });

  test('is not taken for the one that an answer is meant for, and leaves the answer where it is', async ({ page }) => {
    await withoutAnchors(page);
    await long(page);
    await arrive(page);
    await expect(page.getByRole('button', { name: 'New message from Ada' })).toBeVisible();
    await page.keyboard.press('r');
    const answer = page.locator('[data-composer]');
    await expect(answer.locator('[data-chip]')).toHaveText(['Kofi Mensah']);
    await expect(answer.getByRole('textbox', { name: 'Message' })).toBeFocused();
    const top = () => answer.evaluate((el) => Math.round(el.getBoundingClientRect().top));
    const before = await top();
    await arrive(page);
    await expect(text(page, 2)).toHaveText('Take the blue one.');
    // As soon as the browser has drawn it.
    await expect.poll(top).toBe(before);
  });
});

test.describe('a conversation of sixty new messages', () => {
  const sixty = (page: Page) => page.evaluate(() => { for (let n = 0; n < 60; n++) window.demo.receive('Sixty', `Number ${n}. ${'Many words. '.repeat(150)}`); });

  test('has its first text at once, and the others when somebody comes near them', async ({ mail }) => {
    await sixty(mail);
    await read(mail, 'Sixty');
    await expect(text(mail)).toContainText('Number 0.');
    const loaded = mail.locator('article iframe');
    expect(await loaded.count()).toBeLessThan(15);
    await mail.locator('article').last().scrollIntoViewIfNeeded();
    await expect(loaded.last().contentFrame().locator('body')).toContainText('Number 59.');
    expect(await loaded.count()).toBeLessThan(30);
  });

  test('stays where the reader is while texts arrive above, also where the browser does not see to that', async ({ page }) => {
    await withoutAnchors(page);
    await sixty(page);
    await read(page, 'Sixty');
    await expect(text(page)).toContainText('Number 0.');
    const { at, top } = await page.locator('.scroll', { has: page.locator('article') }).evaluate((s) => {
      s.scrollTop = s.scrollHeight / 2;
      const all = [...s.querySelectorAll('article')];
      const at = all.findIndex((a) => a.getBoundingClientRect().bottom > s.getBoundingClientRect().top);
      return { at, top: all[at]!.getBoundingClientRect().top };
    });
    const articles = page.locator('article');
    await expect(articles.nth(at - 1).locator('iframe').contentFrame().locator('body')).toContainText(`Number ${at - 1}.`);
    expect(Math.abs(await articles.nth(at).evaluate((a) => a.getBoundingClientRect().top) - top)).toBeLessThan(2);
  });
});

test.describe('who wrote it', () => {
  test('are all authors, in the message and in the list', async ({ mail }) => {
    await open(mail, '?still&odd');
    await expect(row(mail, 'Two of us are writing')).toContainText('Luca, Yuki');
    await read(mail, 'Two of us are writing');
    const message = article(mail, /Luca Moretti and Yuki Tanaka/);
    for (const who of ['Luca Moretti', '<luca.moretti@portolano.example>', 'Yuki Tanaka', '<yuki.tanaka@portolano.example>']) await expect(message.getByText(who, { exact: true })).toBeVisible();
    await message.getByRole('button', { name: /^to / }).click();
    await expect(mail.getByRole('dialog', { name: 'Details' })).toContainText('yuki.tanaka@portolano.example');
  });

  test('is not hidden behind somebody the user knows', async ({ mail }) => {
    await open(mail, '?still&odd');
    await expect(row(mail, 'Your account needs attention')).toContainText('x');
    await read(mail, 'Your account needs attention');
    await expect(article(mail, /Meridian Credit Union/).getByText('x@mailer-9.example', { exact: true })).toBeVisible();
  });

  test('cannot turn the letters of a name around', async ({ mail }) => {
    await open(mail, '?still&odd');
    await read(mail, 'Unusual activity');
    const name = await article(mail, /Meridian/).locator('header b').first().textContent();
    expect(name).toBe('Meridian Credit )deifirev( noinU');
  });
});

test.describe('links', () => {
  test('have one tooltip and one name, and that is where they lead', async ({ mail }) => {
    await open(mail, '?still&odd');
    await read(mail, 'Your account needs attention');
    const links = text(mail).locator('a');
    await expect(links).toHaveCount(2);
    await expect(links.first()).toHaveAttribute('title', 'https://mailer-9.example/login');
    await expect(text(mail).locator('[title*="meridian"], [aria-label]')).toHaveCount(0);
  });
});

test.describe('with the keyboard', () => {
  test('the next message is the one after that with which reading begins', async ({ mail }) => {
    // The last two of four are new.
    await read(mail, 'Harbour chart, second proof');
    await mail.keyboard.press('n');
    await expect(article(mail, /Ines Carvalho/)).toBeFocused();
    await mail.keyboard.press('p');
    await expect(article(mail, /Hanna Weiss/).last()).toBeFocused();
    await mail.keyboard.press('u');
    await read(mail, 'Saturday?');
    await mail.keyboard.press('p');
    await expect(article(mail, /Robin/)).toBeFocused();
  });

  test('its shortcuts work inside of a message as well', async ({ mail }) => {
    await mail.getByRole('tab', { name: 'Updates' }).click();
    await read(mail, 'Unusual sign-in: confirm your account within 24 hours');
    const inside = () => mail.evaluate(() => document.activeElement?.tagName === 'IFRAME');
    while (!await inside()) await mail.keyboard.press('Tab');
    await mail.keyboard.press('u');
    await expect(row(mail, 'Unusual sign-in')).toBeVisible();
  });
});

test.describe('encrypted mail', () => {
  test('shows the subject inside of it, also in an answer', async ({ mail }) => {
    await open(mail, '?still&odd');
    await row(mail, 'Where the deed is kept').click();
    await expect(mail.getByRole('heading', { level: 1, name: 'Where the deed is kept' })).toBeVisible();
    await mail.keyboard.press('r');
    await mail.locator('[data-composer] [contenteditable=true]').last().pressSequentially('Thank you');
    await expect.poll(() => mail.evaluate(() => (window.demo.calls.findLast((c) => c.method === 'drafts.save')?.params as { draft: { subject: string } } | undefined)?.draft.subject)).toBe('Re: Where the deed is kept');
  });

  test('does not offer to load pictures, and says why', async ({ mail }) => {
    await open(mail, '?still&odd');
    await row(mail, 'Where the deed is kept').click();
    await expect(mail.getByText('Pictures from the web are never shown in an encrypted message')).toBeVisible();
    await expect(mail.getByRole('button', { name: 'Show pictures' })).toHaveCount(0);
    await expect(mail.getByRole('button', { name: 'Always from this sender' })).toHaveCount(0);
  });

  test('says when it was signed long before', async ({ mail }) => {
    await open(mail, '?still&odd');
    await row(mail, 'Where the deed is kept').click();
    await expect(mail.getByText(/The signature is from .*That is far from the date of the message/)).toBeVisible();
  });
});

test('a sender who wants to know whether a message was read is told once, and only if the user wishes', async ({ mail }) => {
  await read(mail, 'Contract for the archive project');
  const wish = mail.getByRole('note').filter({ hasText: 'Dana Whitlock would like to know that you have read this.' });
  await wish.getByRole('button', { name: 'Send receipt' }).click();
  await expect(mail.getByText('Read receipt sent')).toBeVisible();
  await expect(wish).toHaveCount(0);
  await open(mail, '?still&odd');
  await read(mail, 'Please tell the other office');
  await expect(mail.getByText('This message asks you to tell archive@elsewhere.example that you have read it. That is not the address it came from.')).toBeVisible();
});

test.describe('an invitation', () => {
  test('shows the answer that was given, at once and later', async ({ mail }) => {
    await open(mail, '?still&slow');
    await read(mail, 'Invitation: Tide tables review');
    const yes = mail.getByRole('button', { name: 'Yes', exact: true });
    const maybe = mail.getByRole('button', { name: 'Maybe', exact: true });
    await yes.click();
    await expect(yes).toHaveAttribute('aria-pressed', 'true');
    await mail.waitForTimeout(500);
    await expect(yes).toHaveAttribute('aria-pressed', 'true');
    await expect(mail.getByText('Priya Raman will be told: yes')).toBeVisible();
    await maybe.click();
    await expect(maybe).toHaveAttribute('aria-pressed', 'true');
    await expect(yes).toHaveAttribute('aria-pressed', 'false');
    await mail.keyboard.press('u');
    await read(mail, 'Invitation: Tide tables review');
    await expect(maybe).toHaveAttribute('aria-pressed', 'true');
  });

  test('that comes back every week is not over, and names who gets the answer', async ({ mail }) => {
    await open(mail, '?still&odd');
    await read(mail, 'Every week: walk along the pier');
    const card = mail.getByRole('region', { name: 'Invitation' });
    await expect(card).toContainText('Every week, since');
    await expect(card.getByRole('button', { name: 'Yes', exact: true })).toBeVisible();
    await expect(card).toContainText('Your answer goes to: Luca Moretti <luca.moretti@portolano.example>, who did not send this message');
  });

  test('that somebody else calls off is no reason to stay at home', async ({ mail }) => {
    await open(mail, '?still&odd');
    await read(mail, 'Cancelled: Tide tables review');
    await expect(mail.getByRole('region', { name: 'Invitation' })).toContainText('Organiser: Priya Raman <priya.raman@tidewater.example>. They did not send this message, so ask them before you rely on it.');
  });

  test('that was changed or called off later leads to what counts, and cannot be answered any more', async ({ mail }) => {
    await open(mail, '?still&odd');
    await read(mail, 'Crane inspection');
    const cards = mail.getByRole('region', { name: 'Invitation' });
    await expect(cards.first()).toContainText('This invitation was changed later.');
    await expect(cards.first()).toContainText('Organiser: Priya Raman');
    await expect(cards.first().getByRole('button', { name: /Yes|calendar/ })).toHaveCount(0);
    await cards.first().getByRole('button', { name: 'Show the new one' }).click();
    await expect(article(mail, /Priya Raman/).last()).toBeFocused();
    await expect(cards.last().getByRole('button', { name: 'Yes', exact: true })).toBeEnabled();
    await mail.keyboard.press('u');
    await read(mail, 'Fire drill');
    await expect(cards.first()).toContainText('This event was called off later.');
    await expect(cards.last()).toContainText('Cancelled: Fire drill');
  });

  test('that cannot be answered keeps its question', async ({ mail }) => {
    await open(mail, '?still&odd');
    await read(mail, 'An invitation nobody else can read');
    const yes = mail.getByRole('button', { name: 'Yes', exact: true });
    await yes.click();
    await expect(mail.getByText('This invitation is encrypted')).toBeVisible();
    await expect(yes).toHaveAttribute('aria-pressed', 'false');
    await expect(yes).toBeEnabled();
  });
});

test.describe('where another calendar is usual', () => {
  test.use({ locale: 'fa-IR' });
  test('an invitation has one date, not half of each', async ({ mail }) => {
    await open(mail, '?still');
    await read(mail, 'Invitation: Tide tables review');
    const card = mail.getByRole('region', { name: 'Invitation' });
    const day = await card.locator('b').innerText();
    expect(day).toMatch(/^[\u06f0-\u06f9]+$/);
    await expect(card.locator('p').first()).toContainText(new RegExp(`(^|\\P{Nd})${day}\\P{Nd}`, 'u'));
  });
});

test.describe('where am and pm have other names', () => {
  // There is no translation for it, so everything but the time is in English.
  test.use({ locale: 'zh-TW' });
  test('a time that is offered can be taken, and another one written', async ({ mail }) => {
    await open(mail, '?still');
    await mail.getByRole('row').filter({ hasText: 'Three books are due on Friday' }).click();
    await mail.getByRole('button', { name: 'Snooze' }).click();
    await mail.getByRole('menuitem', { name: 'Pick a date and time' }).click();
    const [time, snooze] = [mail.getByRole('textbox', { name: 'Time' }), mail.getByRole('button', { name: 'Snooze', exact: true }).last()];
    await expect(time).toHaveAttribute('aria-invalid', 'false');
    await expect(snooze).toBeEnabled();
    await time.fill('3:15 pm');
    await snooze.click();
    await expect(mail.getByText(/^Conversation snoozed until .*3:15$/)).toBeVisible();
  });
});

test.describe('an attached message', () => {
  const page = '?still#/starred';
  const opened = (mail: Page, name: string) => mail.getByRole('dialog', { name, exact: true });

  test('is read here, and so is the one in it', async ({ mail }) => {
    await open(mail, page);
    await read(mail, 'Notes from the shore walk');
    const file = mail.getByRole('button', { name: 'Open What we found.eml' });
    await file.click();
    const letter = opened(mail, 'What we found');
    await expect(letter).toContainText('Luca Moretti <luca.moretti@portolano.example>');
    await expect(letter).toContainText('Nobody has checked who wrote it.');
    // Its keys scroll the text from the beginning, and press no button.
    await expect(letter.locator('.scroll')).toBeFocused();
    const words = letter.locator('iframe').contentFrame().locator('body');
    await expect(words).toContainText('the slipway is gone');
    await expect(words.locator('a')).toHaveAttribute('title', 'https://portolano.example/walk');
    const pictures = letter.getByRole('button', { name: 'Show pictures' });
    await pictures.click();
    await expect(pictures).toHaveCount(0);
    // Whoever made it up would have chosen a name that is trusted.
    await expect(letter.getByRole('button', { name: 'Always from this sender' })).toHaveCount(0);

    await letter.getByRole('button', { name: 'Open The slipway in 1987.eml' }).click();
    const older = opened(mail, 'The slipway in 1987');
    await expect(older.locator('iframe').contentFrame().locator('body')).toContainText('a boat house');
    await mail.keyboard.press('Escape');
    await expect(older).toHaveCount(0);
    await expect(letter).toBeVisible();
    await mail.keyboard.press('Escape');
    await expect(letter).toHaveCount(0);
    await expect(file).toBeFocused();
    // The keys belong to the conversation again.
    await mail.keyboard.press('u');
    await expect(row(mail, 'Notes from the shore walk')).toBeVisible();
  });

  test('says why it cannot be shown, and shows it later', async ({ mail }) => {
    await open(mail, page);
    await read(mail, 'Notes from the shore walk');
    // Not only the next one: that can be a text which is loaded in advance.
    await mail.evaluate((e) => window.demo.fail('messages.body', e, 99), network);
    await mail.getByRole('button', { name: 'Open What we found.eml' }).click();
    const letter = opened(mail, 'What we found');
    await expect(letter).toContainText('The text could not be loaded. The server cannot be reached.');
    await mail.evaluate((e) => window.demo.fail('messages.body', e, 0), network);
    await letter.getByRole('button', { name: 'Try again' }).click();
    await expect(letter.locator('iframe').contentFrame().locator('body')).toContainText('the slipway is gone');
  });

  test('is in the way of nothing: not of a notification, and not after a lock', async ({ mail }) => {
    await open(mail, page);
    await read(mail, 'Notes from the shore walk');
    const file = mail.getByRole('button', { name: 'Open What we found.eml' });
    const letter = opened(mail, 'What we found');
    await file.click();
    await expect(letter).toBeVisible();
    const { items } = await rpc(mail, 'threads.list', { view: { type: 'all', account_id: null }, offset: 0, limit: 500 });
    const other = items.find((r) => r.subject === 'Contract for the archive project')!.id;
    await mail.evaluate((thread_id) => window.demo.emit({ type: 'open_thread', thread_id }), other);
    await expect(mail.getByRole('heading', { level: 1, name: 'Contract for the archive project' })).toBeVisible();
    await expect(letter).toHaveCount(0);

    await open(mail, page);
    await read(mail, 'Notes from the shore walk');
    // Its text comes after the lock.
    await mail.evaluate(() => window.demo.hold('attachments.open'));
    await file.click();
    await mail.evaluate(() => window.demo.store('locked'));
    await expect(mail.getByRole('button', { name: 'Unlock' })).toBeVisible();
    await mail.evaluate(() => window.demo.release('attachments.open'));
    await mail.evaluate(() => window.demo.store('open'));
    await expect(mail.getByRole('heading', { level: 1, name: 'Notes from the shore walk' })).toBeVisible();
    await expect(letter).toHaveCount(0);
  });
});

test('a file that is on its way for long does not leave anybody wondering', async ({ mail }) => {
  await mail.getByRole('tab', { name: 'Updates' }).click();
  await read(mail, 'Your journey on Saturday: Millbrook to Saltmarsh');
  const note = mail.getByText(/^Opening .*…$/);
  await mail.evaluate(() => window.demo.hold('attachments.open'));
  await mail.getByRole('region', { name: 'Attachments' }).getByRole('button', { name: 'Open' }).first().click();
  await expect(note).toBeVisible();
  await mail.evaluate(() => window.demo.release('attachments.open'));
  await expect(note).toHaveCount(0);
});

test('on paper are the pictures that are on the screen', async ({ mail }) => {
  await mail.getByRole('tab', { name: 'Updates' }).click();
  await mail.evaluate(() => { window.print = () => {}; });
  await read(mail, 'Your journey on Saturday: Millbrook to Saltmarsh');
  const asked = () => mail.evaluate(() => window.demo.calls.filter((c) => c.method === 'messages.body').map((c) => (c.params as { load_images: boolean }).load_images));
  const print = mail.getByRole('button', { name: 'Print all' });
  await print.click();
  await expect.poll(asked).toEqual([false, false]);
  await mail.getByRole('button', { name: 'Show pictures' }).click();
  await expect(mail.getByRole('button', { name: 'Show pictures' })).toHaveCount(0);
  await print.click();
  await expect.poll(asked).toEqual([false, false, true, true]);
});

test('on paper, a text that could not be loaded is missing by name, and the others are there', async ({ mail }) => {
  await read(mail, 'Saturday?');
  await mail.evaluate((e) => { window.demo.fail('messages.body', e); window.print = () => {}; }, network);
  await mail.getByRole('button', { name: 'Print all' }).click();
  await expect(mail.getByText('The text of 1 message will be missing on paper. The server cannot be reached.')).toBeVisible();
  const bodies = mail.locator('iframe[sandbox*="allow-modals"]').contentFrame().locator('.pr-body');
  await expect(bodies.first()).toContainText('could not be loaded, so it is missing here');
  await expect(bodies.last()).toContainText('Ten is good.');
});

test('on paper, no message covers another one or its sender', async ({ mail, context }) => {
  await open(mail, '?still&odd');
  await read(mail, 'Do you agree?');
  await mail.getByRole('button', { name: 'Print all' }).click();
  const frame = mail.locator('iframe[sandbox*="allow-modals"]');
  await expect(frame).toBeAttached();
  const sheet = await context.newPage();
  await sheet.setContent((await frame.getAttribute('srcdoc'))!);
  await sheet.emulateMedia({ media: 'print' });
  // What is on top where the names stand are the names.
  const covered = await sheet.evaluate(() => [...document.querySelectorAll('b, .pr-from > :first-child, h1')].filter((el) => !el.closest('.pr-body')).map((el) => {
    const r = el.getBoundingClientRect();
    const top = document.elementFromPoint(r.left + 20, r.top + r.height / 2);
    return el === top || el.contains(top) ? null : `${el.textContent} is under ${top?.textContent}`;
  }).filter(Boolean));
  expect(covered).toEqual([]);
  await expect(sheet.getByText('Kofi Mensah').first()).toBeVisible();
});

test.describe('little room', () => {
  /** What makes the page or the conversation scroll sideways, sticks out of it, is hard to hit, or lies on a button. */
  const wrong = (pane: Element): string[] => {
    const found: string[] = [];
    const box = (e: Element) => e.getBoundingClientRect();
    const room = box(pane);
    const [page, body] = [document.scrollingElement!, pane.querySelector('.scroll')!];
    if (page.scrollWidth > innerWidth) found.push(`the page is ${page.scrollWidth} px wide`);
    if (body.scrollWidth > body.clientWidth) found.push(`the conversation is ${body.scrollWidth} px wide, and there are ${body.clientWidth}`);
    const name = (e: Element) => (e.getAttribute('aria-label') ?? e.textContent!).trim().slice(0, 40);
    for (const e of pane.querySelectorAll('button, h1, time, iframe, header b, header .mail, .mark')) {
      const r = box(e);
      if (r.width > 0 && (r.left < room.left - 0.5 || r.right > room.right + 0.5)) found.push(`${name(e)} sticks out: ${r.left} to ${r.right}`);
    }
    for (const b of pane.querySelectorAll('[role=toolbar] button, header .side button')) if (box(b).width < 28 || box(b).height < 28) found.push(`${name(b)}: ${box(b).width} x ${box(b).height}`);
    for (const header of pane.querySelectorAll('article header')) {
      for (const words of header.querySelectorAll('b, .mail, .to, .time')) for (const icon of header.querySelectorAll('.side svg')) {
        const [a, b] = [box(words), box(icon)];
        if (Math.min(a.right, b.right) - Math.max(a.left, b.left) > 1 && Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 3) found.push(`${name(words)} lies on a button`);
      }
    }
    return found;
  };
  // The third is a window of 1280 x 800 in which everything is twice as large.
  for (const [width, height, pane] of [[360, 740, 'off'], [390, 844, 'off'], [640, 400, 'off'], [980, 740, 'right']] as const) {
    test(`is enough for every conversation: ${width} x ${height}${pane === 'off' ? '' : ', beside the list'}`, async ({ mail }) => {
      await mail.setViewportSize({ width, height });
      await open(mail, '?still&odd');
      await mail.evaluate((reading_pane) => window.demo.settings({ reading_pane }), pane);
      await mail.getByRole('row').first().click();
      const title = mail.getByRole('heading', { level: 1 });
      for (let i = 0; i < 16; i++) {
        const subject = (await title.textContent())!;
        await expect(mail.locator('article iframe').last()).toBeVisible();
        expect(await mail.locator('.pane').evaluate(wrong), subject).toEqual([]);
        await mail.keyboard.press('j');
        await expect(title).not.toHaveText(subject);
      }
    });
  }
});
