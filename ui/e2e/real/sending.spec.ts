// The way out: later, to people who must not know of each other, to addresses that do not exist, and what remains of it in Sent.
import { expect, test } from './app';
import { header, parsed, textOf } from './parsed';
import { User, type Kind } from './servers';
import { answer, asWritten, compose, field, letter, option, subject, text, toast, windows } from './writer';

const arrived = async (user: User, folder?: string) => {
  await expect.poll(async () => (await user.messages(folder)).length, { timeout: 15_000 }).toBe(1);
  return parsed((await user.messages(folder))[0]!.raw);
};

test('a letter for tomorrow waits while the program is closed, and can go at once after all', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User('stalwart')];
  await app.add(me, { undo_send_secs: 0 });
  const w = await compose(page, you.name, 'The new prices', 'From tomorrow on.');
  await w.getByRole('button', { name: 'More ways to send' }).click();
  await page.getByRole('menuitem', { name: /Send later/ }).click();
  await page.getByRole('menuitem', { name: /Tomorrow morning/ }).click();
  await expect(windows(page)).toHaveCount(0);
  await expect(toast(page)).toContainText('Will be sent on');
  await app.end();
  await app.start();
  await page.getByRole('navigation').getByRole('link', { name: /^Scheduled/ }).click();
  await app.row('The new prices').click();
  await expect(page.locator('.notice')).toContainText('Will be sent on');
  expect(await you.messages()).toEqual([]);
  await page.getByRole('button', { name: 'Send now' }).click();
  expect(header(await arrived(you), 'Subject')).toEqual(['The new prices']);
  await arrived(me, 'Sent');
});

for (const [kind, folder] of [['full', 'Sent'], ['stalwart', 'Sent Items'], ['minimal', 'INBOX.Sent']] as [Kind, string][]) {
  test(`${kind}: nobody hears of those in Bcc, and only the own copy names them`, async ({ app }) => {
    const { page } = app;
    const [me, ann, bob, cid] = [new User(kind), new User('full', 'ann'), new User('full', 'bob'), new User('stalwart', 'cid')];
    await app.add(me, { undo_send_secs: 0 });
    const w = await compose(page, `Ann <${ann.name}>`, 'To some of you', 'Only one of you knows.');
    await page.keyboard.press('Control+Shift+b');
    await expect(field(w, 'Bcc')).toBeFocused();
    await page.keyboard.type(`${bob.name}, ${cid.name},`);
    await expect(w.locator('[data-chip]')).toHaveCount(3);
    await page.keyboard.press('Control+Enter');
    for (const user of [ann, bob, cid]) {
      await arrived(user);
      expect(asWritten((await user.messages())[0]!.raw)).not.toMatch(new RegExp(`${bob.name}|${cid.name}|^Bcc`, 'im'));
    }
    expect(header(await arrived(me, folder), 'Bcc')).toEqual([`${bob.name}, ${cid.name}`]);
    // It is not that the server has another one of its own.
    await page.getByRole('navigation').getByRole('link', { name: /^Sent/ }).first().click();
    await app.row('To some of you').click();
    await expect(page.locator('article')).toContainText('bcc: ');
    await expect(page.locator('article')).toHaveCount(1);
    await expect.poll(async () => (await me.messages(folder)).length).toBe(1);
  });
}

test('what was sent is in Sent at once, and can be sent again from there', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('minimal'), new User()];
  await app.add(me, { undo_send_secs: 0 });
  const w = await compose(page, you.name, 'Timetable', 'From Monday on.');
  await text(w).press('Control+Enter');
  await expect(toast(page)).toContainText('Sent');
  // This server files nothing by itself. For the first message of an account it takes some seconds until that is clear.
  await page.getByRole('navigation').getByRole('link', { name: 'Sent' }).first().click();
  await app.row('Timetable').click();
  await expect(letter(page)).toContainText('From Monday on.');
  const message = page.locator('article[data-message]');
  await expect(message).not.toContainText('Sending');
  await message.getByRole('button', { name: 'More', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Edit as new' }).click();
  await expect(text(windows(page).last())).toContainText('From Monday on.');
  await expect.poll(async () => (await me.messages('INBOX.Sent')).length, { timeout: 30_000 }).toBe(1);
});

test('an address that does not exist is named, and corrected without writing everything again', async ({ app }) => {
  const { page } = app;
  const [me, ann, bob] = [new User(), new User('full', 'ann'), new User('full', 'bob')];
  await app.add(me, { undo_send_secs: 0 });
  await compose(page, `${ann.name}, rejected@example.com`, 'Moving house', 'On Monday.');
  await page.keyboard.press('Control+Enter');
  await arrived(ann);
  const notice = page.locator('.toast').filter({ hasText: 'rejected@example.com' });
  await expect(notice).toBeVisible();
  await page.getByRole('navigation').getByRole('link', { name: /^Sent/ }).first().click();
  await app.row('Moving house').click();
  await expect(page.locator('.notice').first()).toContainText('Not delivered to rejected@example.com');
  await page.getByRole('button', { name: 'Correct the address' }).click();
  const w = windows(page).last();
  await expect(w.locator('[data-chip]')).toHaveText(['rejected@example.com']);
  await expect(text(w)).toContainText('On Monday.');
  await w.getByRole('button', { name: 'Remove rejected@example.com' }).click();
  await field(w, 'To').fill(`${bob.name},`);
  await text(w).press('Control+Enter');
  const got = await arrived(bob);
  expect([header(got, 'Subject'), header(got, 'To'), textOf(got).trim()]).toEqual([['Moving house'], [bob.name], 'On Monday.']);
  // Whoever has it already does not get it twice.
  expect((await ann.messages()).length).toBe(1);
});

test('if nobody gets it, the message is not in Sent, and opens again as it was', async ({ app }) => {
  const { page } = app;
  const me = new User();
  await app.add(me, { undo_send_secs: 0 });
  await compose(page, 'rejected@example.com', 'Into the blue', 'Is anybody there?');
  await page.keyboard.press('Control+Enter');
  await expect(toast(page).filter({ hasText: 'Not sent' })).toBeVisible();
  await page.getByRole('navigation').getByRole('link', { name: /^Outbox/ }).click();
  await app.row('Into the blue').click();
  await expect(page.locator('.notice')).toContainText('Not sent');
  expect(await me.messages('Sent')).toEqual([]);
  await page.locator('.notice').getByRole('button', { name: 'Edit' }).click();
  const w = windows(page).last();
  await expect(subject(w)).toHaveValue('Into the blue');
  await expect(text(w)).toContainText('Is anybody there?');
});

test('a receipt is asked for, and given only if the reader wants to', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User('full', 'mira'), new User('stalwart', 'theo')];
  await app.add(me, { undo_send_secs: 0 });
  const w = await compose(page, you.name, 'The contract', 'Please confirm.');
  await option(page, w, 'Ask for a read receipt');
  await text(w).press('Control+Enter');
  expect(header(await arrived(you), 'Disposition-Notification-To')[0]).toContain(me.name);
  await app.add(you, { undo_send_secs: 0 });
  await page.getByRole('row').filter({ hasText: 'The contract' }).filter({ hasText: 'mira' }).first().click();
  await expect(letter(page)).toContainText('Please confirm.');
  await expect(page.getByText('would like to know that you have read this')).toBeVisible();
  expect(await me.messages()).toEqual([]);
  await page.getByRole('button', { name: 'Send receipt' }).click();
  await expect(toast(page)).toContainText('Read receipt sent');
  const got = await arrived(me);
  expect(got.shape).toMatch(/^multipart\/report\(text\/plain message\/disposition-notification/);
  expect(got.parts.find((p) => p.type === 'message/disposition-notification')!.content.toString()).toMatch(/^Disposition: manual-action\/MDN-sent-manually; displayed/m);
  await expect(page.getByText('would like to know that you have read this')).toHaveCount(0);
});

test('a message without a subject, or without the file it speaks of, is not sent by mistake', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User()];
  await app.add(me, { undo_send_secs: 0 });
  const w = await compose(page, you.name, '', 'Please find the plan attached.');
  await page.keyboard.press('Control+Enter');
  const dialog = page.locator('dialog[open]');
  await expect(dialog).toContainText('Send without a subject?');
  await dialog.getByRole('button', { name: 'Back' }).click();
  await expect(subject(w)).toBeFocused();
  await page.keyboard.type('The plan');
  await page.keyboard.press('Control+Enter');
  await expect(dialog).toContainText('Did you forget the file?');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(windows(page)).toHaveCount(1);
  await text(w).press('Control+Enter');
  await dialog.getByRole('button', { name: 'Send without file' }).click();
  expect(header(await arrived(you), 'Subject')).toEqual(['The plan']);
});

test('two accounts of one program write to each other, and each conversation says who has written', async ({ app }) => {
  const { page } = app;
  const [work, home] = [new User('full', 'work'), new User('stalwart', 'home')];
  await app.add(work, { undo_send_secs: 0 });
  await app.add(home, { undo_send_secs: 0 });
  await page.getByRole('navigation').getByRole('link', { name: /^Inbox/ }).first().click();
  const w = await compose(page, home.name, 'Do not forget the milk', 'Two bottles.');
  await expect(w.getByRole('button', { name: /^From / })).toContainText('work');
  await page.keyboard.press('Control+Enter');
  await arrived(home);
  await app.row('Do not forget the milk').click();
  await answer(page, 'r');
  await page.keyboard.type('Bought.');
  await page.keyboard.press('Control+Enter');
  const got = await arrived(work);
  expect([header(got, 'From')[0], header(got, 'To')[0]]).toEqual([expect.stringContaining(home.name), expect.stringContaining(work.name)]);
});
