// Lists: what they show and where the keyboard and the selection are, while mail comes and goes, answers
// are late, and there is little room.
import type { Locator, Page } from '@playwright/test';
import type { Action, Method, SyncStatus, Target } from '../src/lib/ipc/client';
import { expect, open, remotely, row, rpc, test } from './demo';

const network = { kind: 'network', message: 'The server cannot be reached.' } as const;
const rows = (page: Page) => page.getByRole('row');
const grid = (page: Page) => page.getByRole('grid');
/** The subject of the row the keyboard is on. */
const at = (page: Page) => page.locator('.row.current .subject');
const text = async (l: Locator) => (await l.textContent())!;
const scrollTo = (page: Page, y: number) => grid(page).evaluate((el, top) => { el.scrollTop = top; }, y);
/** What can be seen first, and how far from the top it is. */
const first = (page: Page) => grid(page).evaluate((el) => {
  const top = el.getBoundingClientRect().top;
  const seen = [...el.querySelectorAll('[role=row]')].map((r) => ({ subject: r.querySelector('.subject')!.textContent, y: Math.round(r.getBoundingClientRect().top - top) }));
  return seen.filter((r) => r.y >= 0).sort((a, b) => a.y - b.y)[0];
});
/** What was done last, and to what. */
const target = (page: Page) => page.evaluate(() => (window.demo.calls.findLast((c) => c.method === 'actions.apply')?.params as { target: Target } | undefined)?.target);

async function answerLater(page: Page, subject: string, words: string, everybody = false): Promise<void> {
  await row(page, subject).click();
  await expect(page.getByRole('heading', { level: 1, name: subject })).toBeVisible();
  await page.keyboard.press(everybody ? 'a' : 'r');
  await page.locator('[data-composer] [contenteditable=true]').last().pressSequentially(words);
  await page.getByRole('button', { name: 'More ways to send' }).click();
  await page.getByRole('menuitem', { name: 'Send later' }).click();
  await page.getByRole('menuitem').first().click();
  await expect(page.locator('[data-composer]')).toHaveCount(0);
  await page.keyboard.press('u');
}

test('two answers to one message that wait to be sent are two rows', async ({ mail }) => {
  await answerLater(mail, 'Saturday?', 'The first answer');
  await answerLater(mail, 'Saturday?', 'The second answer');
  await mail.getByRole('link', { name: 'Scheduled' }).click();
  const both = rows(mail).filter({ hasText: 'Saturday?' });
  await expect(both).toHaveCount(2);
  await both.nth(1).getByRole('checkbox').click();
  await expect(both.nth(1)).toHaveAttribute('aria-selected', 'true');
  await expect(both.nth(0)).toHaveAttribute('aria-selected', 'false');
  // The keys tell them apart as well.
  await mail.keyboard.press('k');
  await mail.keyboard.press('x');
  await expect(both.nth(0)).toHaveAttribute('aria-selected', 'true');
  await mail.keyboard.press('x');
  await expect(both.nth(0)).toHaveAttribute('aria-selected', 'false');
  await expect(both.nth(1)).toHaveAttribute('aria-selected', 'true');
  await mail.getByRole('toolbar', { name: 'Conversations' }).getByRole('button', { name: 'Do not send' }).click();
  await expect(both).toHaveCount(1);
});

test('a conversation is answered or forwarded from its menu', async ({ mail }) => {
  const menu = async (subject: string, what: string) => {
    await row(mail, subject).click({ button: 'right' });
    await mail.getByRole('menuitem', { name: what, exact: true }).click();
    await expect(mail.getByRole('heading', { level: 1, name: subject })).toBeVisible();
  };
  const composer = mail.locator('[data-composer]');
  await menu('Harbour chart, second proof', 'Reply to all');
  await expect(composer.getByRole('textbox', { name: 'Message' })).toBeFocused();
  await mail.keyboard.press('Escape');
  await mail.keyboard.press('u');
  await menu('Saturday?', 'Forward');
  await expect(composer.getByRole('combobox', { name: 'To', exact: true })).toBeFocused();
  await mail.keyboard.press('Escape');
  await mail.keyboard.press('u');
  // It takes one message to be answered.
  for (const subject of ['Saturday?', 'Harbour chart, second proof']) await row(mail, subject).getByRole('checkbox').click();
  await row(mail, 'Saturday?').click({ button: 'right' });
  await expect(mail.getByRole('menuitem', { name: 'Open' })).toBeVisible();
  await expect(mail.getByRole('menuitem', { name: 'Reply', exact: true })).toHaveCount(0);
});

test.describe('what can be done about mail on its way out', () => {
  const offered = async (it: Locator): Promise<(string | null)[]> => {
    await it.hover();
    return it.locator('.quick').getByRole('button').evaluateAll((all) => all.map((b) => b.getAttribute('aria-label')));
  };
  test('depends on whether somebody may have it already', async ({ mail }) => {
    await open(mail, '?still#/scheduled');
    const it = row(mail, 'Pilot books on Wednesday');
    await expect.poll(() => offered(it)).toEqual(['Send now', 'Do not send']);
    await mail.evaluate(() => window.demo.delivery('uncertain', 'failed'));
    await it.getByRole('button', { name: 'Send now' }).click();
    await mail.getByRole('link', { name: 'Outbox' }).click();

    // Nobody can take back what may have arrived.
    await expect(it).toContainText('Perhaps not sent');
    await expect.poll(() => offered(it)).toEqual(['It did arrive', 'Send again']);
    await it.click({ button: 'right' });
    await expect(mail.getByRole('menuitem')).toHaveText(['Open', 'It did arrive', 'Send again']);
    await mail.keyboard.press('Escape');
    await it.getByRole('checkbox').click();
    const tools = mail.getByRole('toolbar', { name: 'Conversations' });
    await expect(tools.getByRole('button', { name: 'Do not send' })).toHaveCount(0);
    // Sending again could deliver it twice, so that needs a second look.
    await tools.getByRole('button', { name: 'Send again' }).click();
    await mail.getByRole('dialog', { name: 'Send it again?' }).getByRole('button', { name: 'Send again' }).click();

    // The server has refused it, so that nobody has it.
    await expect(it.locator('.leaving')).toHaveText('Not sent');
    await expect.poll(() => offered(it)).toEqual(['Try now', 'Do not send']);
    await it.getByRole('button', { name: 'Do not send' }).click();
    await expect(it).toHaveCount(0);
    await expect(mail.getByText('Not sent. The message is in Drafts')).toBeVisible();
  });
  test('is something else if only some did not get it', async ({ mail }) => {
    await answerLater(mail, 'Harbour chart, second proof', 'For everybody', true);
    await mail.evaluate(() => window.demo.delivery('rejected'));
    await mail.getByRole('link', { name: 'Scheduled' }).click();
    const it = row(mail, 'Harbour chart, second proof');
    await it.hover();
    await it.getByRole('button', { name: 'Send now' }).click();
    await mail.getByRole('link', { name: 'Outbox' }).click();
    await expect(it).toContainText('Not delivered to all');
    await expect.poll(() => offered(it)).toEqual(['Try them again', 'Dismiss']);
    await it.getByRole('button', { name: 'Dismiss' }).click();
    await expect(it).toHaveCount(0);
  });
});

test.describe('a double click is one click', () => {
  type Place = { x: number; y: number };
  const middle = async (l: Locator): Promise<Place> => { const b = (await l.boundingBox())!; return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; };
  /** As people do it, with time for the page to change in between. `then`: where the second half lands, if not at the same place. */
  async function twice(page: Page, first: Locator, then?: () => Promise<Place>): Promise<void> {
    let at = await middle(first);
    for (const clickCount of [1, 2]) {
      await page.mouse.move(at.x, at.y);
      await page.mouse.down({ clickCount });
      await page.mouse.up({ clickCount });
      await page.waitForTimeout(200);
      if (then && clickCount === 1) at = await then();
    }
  }
  const done = (page: Page, type: Action['type']) => page.evaluate((t) => window.demo.calls.filter((c) => c.method === 'actions.apply' && (c.params as { action: Action }).action.type === t).length, type);
  const called = (page: Page, method: Method) => page.evaluate((m) => window.demo.calls.filter((c) => c.method === m).length, method);
  const followed = (page: Page) => called(page, 'app.open_url');

  test('on a button of a row that goes away', async ({ mail }) => {
    const gone = rows(mail).nth(2);
    const subject = await text(gone.locator('.subject'));
    await gone.hover();
    await twice(mail, gone.getByRole('button', { name: 'Archive' }));
    await expect(row(mail, subject)).toHaveCount(0);
    expect(await done(mail, 'archive')).toBe(1);
    await expect(grid(mail)).toBeVisible();
  });
  test('on a button of a row, before the list shows what came of it', async ({ mail }) => {
    await mail.evaluate(() => window.demo.hold('threads.list'));
    const it = rows(mail).nth(2);
    await it.hover();
    await twice(mail, it.getByRole('button', { name: 'Archive' }));
    await expect(mail.getByText('Archived')).toBeVisible();
    expect(await done(mail, 'archive')).toBe(1);
  });
  test('on what the second half would take back', async ({ mail }) => {
    const it = row(mail, 'Three books are due');
    await twice(mail, it.getByRole('button', { name: 'Add star' }));
    await expect(it.getByRole('button', { name: 'Remove star' })).toBeVisible();
    expect(await done(mail, 'unstar')).toBe(0);
    await it.click();
    await twice(mail, mail.getByRole('article').getByRole('button', { name: /^to me/ }));
    await expect(mail.getByRole('dialog', { name: 'Details' })).toBeVisible();
  });
  test('on a file', async ({ mail }) => {
    await open(mail, '?still#/all');
    await mail.evaluate(() => window.demo.settings({ density: 'comfortable' }));
    const it = row(mail, 'Your journey on Saturday');
    const file = it.getByRole('button', { name: 'ticket-QX7M2.pdf' });
    await expect(file).toBeVisible();
    await twice(mail, file);
    expect(await called(mail, 'attachments.open')).toBe(1);
    await it.click();
    // The files move down when the text above them comes.
    await expect(mail.frameLocator('article iframe').getByText('Bicycles need a separate reservation')).toBeVisible();
    await twice(mail, mail.getByRole('region', { name: 'Attachments' }).getByRole('button').first());
    expect(await called(mail, 'attachments.open')).toBe(2);
  });
  test('on a button of a conversation that makes room for the next one', async ({ mail }) => {
    await mail.evaluate(() => window.demo.settings({ after_archive: 'older' }));
    await rows(mail).nth(2).click();
    const title = mail.getByRole('heading', { level: 1 });
    const subject = await text(title);
    const tools = mail.getByRole('toolbar', { name: 'Conversation', exact: true });
    await twice(mail, tools.getByRole('button', { name: 'Archive' }));
    await expect(title).not.toHaveText(subject);
    expect(await done(mail, 'archive')).toBe(1);
    // Going through the mail with the mouse is another matter.
    const position = tools.locator('.end');
    const from = Number((await text(position)).split(' ')[0]);
    await twice(mail, tools.getByRole('button', { name: 'Older' }));
    await expect(position).toContainText(`${from + 2} of`);
  });
  test('on a row, and not on what the message has at the same place', async ({ mail }) => {
    await open(mail, '?still#/all');
    const link = async (): Promise<Place> => {
      const at = () => mail.evaluate(() => {
        const frame = document.querySelector('iframe');
        const [f, a] = [frame?.getBoundingClientRect(), frame?.contentDocument?.querySelector('a[href]')?.getBoundingClientRect()];
        return f && a && f.height > 100 ? { x: f.left + a.left + a.width / 2, y: f.top + a.top + a.height / 2 } : null;
      });
      await expect.poll(at).not.toBeNull();
      return (await at())!;
    };
    await twice(mail, row(mail, 'Unusual sign-in'), link);
    expect(await followed(mail)).toBe(0);
    const { x, y } = await link();
    await mail.mouse.click(x, y);
    await expect.poll(() => followed(mail)).toBe(1);
  });
  test('where the web view reports links that were clicked, and does not count', async ({ mail }) => {
    await open(mail, '?still#/all');
    await row(mail, 'Unusual sign-in').click();
    await expect(mail.locator('iframe').contentFrame().getByRole('link').first()).toBeVisible();
    /** One click after the other, on a button and on the first link. */
    const clicks = (...on: ('button' | 'link')[]) => mail.evaluate((all) => {
      const href = document.querySelector('iframe')!.contentDocument!.querySelector('a[href]')!.getAttribute('href')!;
      for (const what of all) {
        if (what === 'link') window.demo.emit({ type: 'follow_link', href });
        else document.querySelector('h1')!.dispatchEvent(new MouseEvent('click', { bubbles: true, detail: 1 }));
      }
    }, on);
    await mail.waitForTimeout(600);
    await clicks('button', 'link');
    await mail.waitForTimeout(600);
    expect(await followed(mail)).toBe(0);
    await clicks('link', 'link');
    await expect.poll(() => followed(mail)).toBe(1);
    await mail.waitForTimeout(600);
    expect(await followed(mail)).toBe(1);
  });
  test('on what asks a question first', async ({ mail }) => {
    await open(mail, '?still#/junk');
    await rows(mail).first().getByRole('checkbox').click();
    await twice(mail, mail.getByRole('toolbar', { name: 'Conversations' }).getByRole('button', { name: 'Delete forever' }));
    await expect(mail.getByRole('dialog')).toBeVisible();
  });
});

test.describe('while mail comes and goes', () => {
  test('what is on the screen stays where it is', async ({ mail }) => {
    await scrollTo(mail, 645);
    const before = await first(mail);
    await mail.evaluate(() => { window.demo.receive('One more', 'Text'); window.demo.receive('And another', 'Text'); });
    await expect(mail.getByRole('toolbar', { name: 'Conversations' })).toBeVisible();
    await mail.waitForTimeout(500);
    expect(await first(mail)).toEqual(before);
    await scrollTo(mail, 0);
    await expect(row(mail, 'And another')).toBeVisible();
  });

  test('the keyboard stays with its conversation, or goes to the one that takes its place', async ({ mail }) => {
    for (const key of ['j', 'j', 'j']) await mail.keyboard.press(key);
    const here = await text(at(mail));
    const next = await text(rows(mail).nth(3).locator('.subject'));
    await mail.evaluate(() => window.demo.receive('One more', 'Text'));
    await expect(row(mail, 'One more')).toBeVisible();
    await expect(at(mail)).toHaveText(here);
    await remotely(mail, here, { type: 'archive' });
    await expect(at(mail)).toHaveText(next);
    await mail.keyboard.press('e');
    await expect(rows(mail).filter({ hasText: next })).toHaveCount(0);
  });

  test('the selection forgets what is not there any more', async ({ mail }) => {
    const [a, b] = [await text(rows(mail).nth(1).locator('.subject')), await text(rows(mail).nth(2).locator('.subject'))];
    await row(mail, a).getByRole('checkbox').click();
    await row(mail, b).getByRole('checkbox').click();
    await expect(mail.getByText('2 selected')).toBeVisible();
    await remotely(mail, a, { type: 'trash' });
    await expect(mail.getByText('1 selected')).toBeVisible();
    await mail.keyboard.press('e');
    await expect(rows(mail).filter({ hasText: b })).toHaveCount(0);
    expect((await target(mail))!.type).toBe('threads');
    expect(((await target(mail)) as Extract<Target, { type: 'threads' }>).ids).toHaveLength(1);
  });

  test('a list that becomes short under the keyboard still has it', async ({ mail }) => {
    await mail.evaluate(() => window.demo.crowd(5000));
    await expect(mail.getByText(/^5,\d+ conversations$/)).toBeVisible();
    await mail.keyboard.press('j');
    await mail.keyboard.press('End');
    await expect(at(mail)).toHaveText(/^Row \d+$/);
    await mail.evaluate(() => window.demo.crowd(0));
    await expect(at(mail)).not.toHaveText(/^Row \d+$/);
    const last = await text(at(mail));
    await mail.keyboard.press('k');
    await expect(at(mail)).not.toHaveText(last);
    await mail.keyboard.press('j');
    await expect(at(mail)).toHaveText(last);
    await expect(mail.locator(`#${await grid(mail).getAttribute('aria-activedescendant')}`)).toHaveClass(/current/);
  });

  test('a list that cannot be brought up to date says so', async ({ mail }) => {
    await mail.evaluate((e) => window.demo.fail('threads.list', e), network);
    await mail.evaluate(() => window.demo.receive('One more', 'Text'));
    const banner = mail.getByRole('status').filter({ hasText: 'This list may be out of date.' });
    await expect(banner).toContainText('The server cannot be reached.');
    await expect(rows(mail).first()).toBeVisible();
    await banner.getByRole('button', { name: 'Try again' }).click();
    await expect(banner).toHaveCount(0);
    await expect(row(mail, 'One more')).toBeVisible();
  });

  test('the button for new mail turns until every server that was asked has answered, but not for ever', async ({ mail }) => {
    await mail.clock.install();
    await open(mail, '?still');
    const refresh = mail.getByRole('button', { name: 'Refresh', exact: true });
    const account = (id: number, state: SyncStatus['state']) => mail.evaluate(([i, s]) => window.demo.status({ state: s }, i), [id, state] as const);
    // The servers are played by hand.
    const silent = () => mail.evaluate(() => window.demo.answer('accounts.sync_now', {}));
    await account(1, 'syncing');
    await account(2, 'connecting');
    await mail.clock.runFor(1000);
    // Nobody has asked for what an account does by itself.
    await expect(refresh).not.toHaveClass(/spin/);
    await silent();
    await refresh.click();
    await mail.clock.runFor(2000);
    await expect(refresh).toHaveClass(/spin/);
    await account(1, 'idle');
    await expect(refresh).toHaveClass(/spin/);
    // Older mail that arrives after the answer is no part of it.
    await account(2, 'backfilling');
    await expect(refresh).not.toHaveClass(/spin/);
    await account(1, 'syncing');
    await mail.clock.runFor(1000);
    await expect(refresh).not.toHaveClass(/spin/);

    // With a key it is the same. This server never answers.
    await silent();
    await mail.keyboard.press('Shift+n');
    await expect(refresh).toHaveClass(/spin/);
    await mail.clock.runFor(15_000);
    await expect(refresh).toHaveClass(/spin/);
    await mail.clock.runFor(16_000);
    await expect(refresh).not.toHaveClass(/spin/);

    // Nor does it turn for ever if the question itself gets stuck.
    await mail.evaluate(() => window.demo.hold('accounts.sync_now'));
    await refresh.click();
    await mail.clock.runFor(15_000);
    await expect(refresh).toHaveClass(/spin/);
    await mail.clock.runFor(16_000);
    await expect(refresh).not.toHaveClass(/spin/);
  });

  test('a label that another device deletes is left for the inbox', async ({ mail }) => {
    await mail.getByRole('link', { name: 'Travel' }).click();
    await expect(grid(mail)).toHaveAccessibleName('Travel');
    const { mailboxes } = await rpc(mail, 'app.bootstrap', {});
    await rpc(mail, 'mailboxes.delete', { mailbox_id: mailboxes.find((b) => b.name === 'Travel')!.id });
    await expect(grid(mail)).toHaveAccessibleName('Inbox');
    await expect(rows(mail).first()).toBeVisible();
    // An address can be older than what it leads to.
    for (const gone of ['?still#/box/987654', '?still#/u/987654/sent']) {
      await open(mail, gone);
      await expect(grid(mail)).toHaveAccessibleName('Inbox');
      await expect(rows(mail).first()).toBeVisible();
    }
  });
});

test.describe('answers that come late', () => {
  test('are not taken for those of another list', async ({ mail }) => {
    const inbox = await text(rows(mail).first().locator('.subject'));
    await mail.evaluate(() => { window.demo.hold('threads.list'); window.demo.receive('One more', 'Text'); });
    await mail.getByRole('link', { name: 'Starred' }).click();
    await mail.getByRole('link', { name: 'Drafts' }).first().click();
    await expect(grid(mail)).toHaveAccessibleName('Drafts');
    // Until something is known, nothing is claimed.
    await expect(mail.getByText('No drafts')).toHaveCount(0);
    await mail.evaluate(() => window.demo.release('threads.list'));
    await expect(rows(mail).first()).toContainText('To:');
    await expect(rows(mail).filter({ hasText: inbox })).toHaveCount(0);
  });

  test('leave the list where it was while the settings were open', async ({ mail }) => {
    await scrollTo(mail, 480);
    const before = await first(mail);
    const gone = await text(rows(mail).nth(2).locator('.subject'));
    await mail.getByRole('button', { name: 'Settings' }).click();
    await expect(grid(mail)).toHaveCount(0);
    await remotely(mail, gone, { type: 'archive' });
    await mail.goBack();
    await expect(rows(mail).first()).toBeVisible();
    await expect.poll(() => first(mail)).toEqual(before);
    await scrollTo(mail, 0);
    await expect(rows(mail).filter({ hasText: gone })).toHaveCount(0);
  });

  test('are no reason to say that there is no mail', async ({ mail }) => {
    await mail.evaluate(() => window.demo.coverage('loading'));
    await mail.getByRole('link', { name: 'Snoozed' }).click();
    await remotely(mail, 'Boots', { type: 'unsnooze' });
    for (const [state, title] of [['loading', 'Fetching your mail'], ['partial', 'Nothing on this device yet'], ['complete', 'Nothing snoozed']] as const) {
      await mail.evaluate((c) => window.demo.coverage(c), state);
      if (await rows(mail).count() === 0) await expect(mail.getByRole('heading', { name: title })).toBeVisible();
    }
  });
});

test.describe('a hundred thousand conversations', () => {
  test('are as easy to go through as ten', async ({ mail }) => {
    await mail.evaluate(() => window.demo.crowd(100_000));
    await expect(mail.getByText(/^100,\d+ conversations$/)).toBeVisible();
    await mail.keyboard.press('End');
    await expect(at(mail)).toHaveText(/^Row 100\d\d\d$/);
    await expect(at(mail)).toBeInViewport();
    expect(await rows(mail).count()).toBeLessThan(60);
    await mail.keyboard.press('PageUp');
    await expect(at(mail)).toBeInViewport();
    await mail.keyboard.press('Home');
    await expect(rows(mail).first()).toHaveClass(/current/);
    await expect(rows(mail).first()).toHaveAttribute('aria-rowindex', '1');
    // Far away and at once back again: what is asked for on the way does not get in the way.
    await grid(mail).evaluate(async (el) => { for (let i = 1; i <= 40; i++) { el.scrollTop = i * 90_000; await new Promise(requestAnimationFrame); } });
    await expect(mail.locator('.row .subject').filter({ hasText: /^Row \d+$/ }).first()).toBeVisible();
    await expect(mail.locator('.waiting')).toHaveCount(0);
  });

  test('can be selected together, and are one thing for the engine', async ({ mail }) => {
    await mail.evaluate(() => window.demo.crowd(100_000));
    await mail.getByRole('checkbox', { name: 'Select all' }).click();
    await mail.getByRole('button', { name: /^Select all 100,\d+ in / }).click();
    await expect(mail.getByText(/^All 100,\d+ conversations in .* are selected/)).toBeVisible();
    await row(mail, 'Saturday?').dragTo(mail.getByRole('link', { name: 'Money' }));
    await expect.poll(async () => (await target(mail))?.type).toBe('everything');
  });
});

test.describe('dragging', () => {
  const ids = async (page: Page) => ((await target(page)) as Extract<Target, { type: 'threads' }> | undefined)?.ids.length;

  test('takes the whole selection, or only what is not part of it', async ({ mail }) => {
    // That of one account: mail stays in its own.
    await mail.getByRole('navigation').getByRole('link', { name: 'Inbox' }).nth(1).click();
    await expect(row(mail, 'Shelf space')).toHaveCount(0);
    await expect(row(mail, 'Saturday?')).toBeVisible();
    for (const n of [1, 2, 3]) await rows(mail).nth(n).getByRole('checkbox').click();
    await rows(mail).nth(2).dragTo(mail.getByRole('link', { name: 'Family' }));
    await expect.poll(() => ids(mail)).toBe(3);
    await mail.keyboard.press('Escape');
    await rows(mail).nth(0).dragTo(mail.getByRole('link', { name: 'Money' }));
    await expect.poll(() => ids(mail)).toBe(1);
  });

  test('offers nothing that is not possible', async ({ mail }) => {
    // This label is one of the other account.
    await row(mail, 'Saturday?').dragTo(mail.getByRole('link', { name: 'Code' }));
    await mail.waitForTimeout(300);
    expect(await target(mail)).toBeUndefined();
  });

  test('goes on when the conversation changes meanwhile', async ({ mail }) => {
    const to = (await mail.getByRole('link', { name: 'Family' }).boundingBox())!;
    await row(mail, 'Saturday?').hover();
    await mail.mouse.down();
    await mail.mouse.move(to.x + 60, to.y + 40, { steps: 4 });
    await remotely(mail, 'Saturday?', { type: 'star' });
    await mail.evaluate(() => window.demo.receive('One more', 'Text'));
    await expect(row(mail, 'One more')).toBeVisible();
    // Going from the name to the icon does not leave the place.
    await mail.mouse.move(to.x + 60, to.y + 10, { steps: 4 });
    await mail.mouse.move(to.x + 22, to.y + 10, { steps: 2 });
    await expect(mail.locator('.item.over')).toHaveText(/Family/);
    await mail.mouse.up();
    await expect.poll(() => ids(mail)).toBe(1);
    // As with "Move to": it has the label, and has left the inbox.
    await expect(row(mail, 'Saturday?')).toHaveCount(0);
    await mail.getByRole('link', { name: 'Family' }).click();
    await expect(row(mail, 'Saturday?')).toBeVisible();
  });
});

test.describe('little room', () => {
  for (const [width, pane] of [[360, 'off'], [390, 'off'], [600, 'off'], [980, 'right']] as const) {
    test(`${width} px with the reading pane ${pane}`, async ({ mail }) => {
      await mail.setViewportSize({ width, height: 740 });
      await open(mail, '?still&odd');
      await mail.evaluate((reading_pane) => window.demo.settings({ reading_pane }), pane);
      await expect(rows(mail).first()).toBeVisible();
      const found = await grid(mail).evaluate((el) => {
        const page = document.scrollingElement!;
        const list = el.getBoundingClientRect();
        const box = (e: Element) => e.getBoundingClientRect();
        const wrong: string[] = [];
        if (page.scrollWidth > innerWidth) wrong.push(`the page is ${page.scrollWidth} px wide`);
        for (const r of el.querySelectorAll('[role=row]')) {
          const [name, subject, date, check, star] = ['.names', '.subject', '.date', '.check', '.star'].map((s) => r.querySelector(s));
          const about = subject?.textContent?.slice(0, 24);
          if (!subject || box(subject).width < Math.min(90, subject.scrollWidth - 1) || box(subject).right > list.right) wrong.push(`subject of ${about}: ${subject && box(subject).width} px`);
          if (!name || box(name).width < 40 || (date && box(name).right > box(date).left + 1)) wrong.push(`name of ${about}`);
          if (date && box(date).right > list.right) wrong.push(`date of ${about}`);
          for (const [what, b] of [['checkbox', check], ['star', star]] as const) if (b && (box(b).width < 28 || box(b).height < 28)) wrong.push(`${what} of ${about}: ${box(b).width} x ${box(b).height}`);
          if (Math.abs(box(r).height - parseFloat(getComputedStyle(el).getPropertyValue('--row'))) > 0.5) wrong.push(`height of ${about}: ${box(r).height}`);
        }
        const tabs = [...document.querySelectorAll('[role=tab]')].map(box);
        tabs.forEach((t, i) => { const next = tabs[i + 1]; if (next && t.right > next.left + 0.5) wrong.push(`tab ${i} lies on the next one`); });
        const bar = [...document.querySelectorAll('[role=toolbar][aria-label=Conversations] button, header button, [role=search] button, [role=search] input')].map((b) => ({ b, r: box(b) })).filter(({ r }) => r.width > 0);
        for (const { b, r } of bar) if (r.left < 0 || r.right > innerWidth + 0.5) wrong.push(`${b.getAttribute('aria-label')} is outside of the window`);
        return wrong;
      });
      expect(found).toEqual([]);
      // All tabs can be reached, also those that are not in sight.
      const last = mail.getByRole('tab').last();
      await last.focus();
      await expect(last).toBeInViewport({ ratio: 0.9 });
    });
  }
});

test.describe('what was thrown away', () => {
  const subject = 'Harbour chart, second proof';
  const question = (page: Page) => page.getByRole('dialog', { name: /Delete this conversation forever/ });
  test.beforeEach(async ({ mail }) => { await remotely(mail, subject, { type: 'trash' }); });

  test('is deleted for good with the same key, after a question', async ({ mail }) => {
    await open(mail, '?still#/trash');
    await remotely(mail, subject, { type: 'trash' });
    await expect(row(mail, subject)).toBeVisible();
    await mail.keyboard.press('j');
    await mail.keyboard.press('#');
    await question(mail).getByRole('button', { name: 'Cancel' }).click();
    await expect(row(mail, subject)).toBeVisible();
    await mail.keyboard.press('#');
    await question(mail).getByRole('button', { name: 'Delete forever' }).click();
    await expect(row(mail, subject)).toHaveCount(0);
  });
  test('is so wherever it was found', async ({ mail }) => {
    await mail.keyboard.press('/');
    await mail.keyboard.type('in:trash harbour');
    await mail.keyboard.press('Enter');
    await row(mail, subject).click();
    await expect(mail.getByRole('button', { name: 'Delete forever' })).toBeVisible();
    await mail.keyboard.press('#');
    await question(mail).getByRole('button', { name: 'Delete forever' }).click();
    await expect(row(mail, subject)).toHaveCount(0);
  });
  test('goes all at once, and says from where', async ({ mail }) => {
    await mail.evaluate(() => { location.hash = '#/trash'; });
    await expect(row(mail, subject)).toBeVisible();
    await mail.getByRole('button', { name: 'Empty Trash now' }).click();
    await mail.getByRole('dialog', { name: /^Empty Trash/ }).getByRole('button', { name: 'Delete all' }).click();
    await expect(mail.getByRole('heading', { name: 'The trash is empty' })).toBeVisible();
  });
});

test('in a very small window the list has all the room, and the mailboxes are behind a button', async ({ mail }) => {
  await mail.setViewportSize({ width: 480, height: 640 });
  const places = mail.getByRole('navigation', { name: 'Mailboxes' });
  await expect(places).toHaveCount(0);
  expect((await grid(mail).boundingBox())!.width).toBeGreaterThan(460);
  await mail.getByRole('button', { name: 'Main menu' }).click();
  await places.getByRole('link', { name: 'Starred' }).first().click();
  await expect(places).toHaveCount(0);
  await expect(mail).toHaveURL(/#\/starred/);
  await rows(mail).first().click();
  await expect(mail.getByRole('heading', { level: 1 })).toBeVisible();
  expect(await mail.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(480);
});

test('is read out as a table of conversations', async ({ mail }) => {
  await mail.keyboard.press('j');
  await expect(grid(mail)).toBeFocused();
  await expect(grid(mail)).toHaveAttribute('aria-activedescendant', /^thread-\d+$/);
  await expect(row(mail, 'Saturday?')).toMatchAriaSnapshot(`
    - row /Unread/:
      - gridcell "Select Add star":
        - checkbox "Select"
        - button "Add star"
      - gridcell /^Unread, .*messages. 3/
      - gridcell /^Saturday\\? – /
      - gridcell
      - gridcell /\\d/
  `);
});

test('a day and a time to come back are chosen with the keyboard alone', async ({ mail }) => {
  await mail.keyboard.press('j');
  await mail.keyboard.press('b');
  const menu = mail.getByRole('menu', { name: 'Snooze' });
  await expect(menu.getByRole('menuitem').first()).toBeFocused();
  await mail.keyboard.press('End');
  await mail.keyboard.press('Enter');
  const day = menu.locator('[aria-pressed=true]');
  await expect(day).toBeFocused();
  await mail.keyboard.press('ArrowDown');
  const chosen = await day.getAttribute('aria-label');
  // It is a form now: Tab goes on to the time, and Home to the start of what is written there.
  await mail.keyboard.press('Tab');
  await expect(menu.getByLabel('Time')).toBeFocused();
  await mail.keyboard.press('Control+a');
  await mail.keyboard.type('5:30');
  await mail.keyboard.press('Home');
  await mail.keyboard.type('1');
  await mail.keyboard.press('Enter');
  await expect(menu).toHaveCount(0);
  const at = await mail.evaluate(() => { const p = window.demo.calls.filter((c) => c.method === 'actions.apply').at(-1)!.params as { action: { until: number } }; return new Date(p.action.until * 1000); });
  expect([at.getHours(), at.getMinutes()]).toEqual([15, 30]);
  expect(chosen).toContain(String(at.getDate()));
});
