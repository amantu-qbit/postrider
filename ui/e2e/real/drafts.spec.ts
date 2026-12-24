// One draft and several devices: what is begun here goes on there, and the other way round.
import { expect, test, type App } from './app';
import { header, parsed, textOf } from './parsed';
import { type Device, type Kind, User } from './servers';
import { compose, says, subject, text, toast, windows } from './writer';

const DAY = '02-Mar-2020 10:00:00 +0000';
/** What the servers call the folder. */
const DRAFTS: Record<Kind, string> = { full: 'Drafts', stalwart: 'Drafts', minimal: 'INBOX.Drafts' };
const SENT: Record<Kind, string> = { full: 'Sent', stalwart: 'Sent Items', minimal: 'INBOX.Sent' };
/** As another program writes it. */
const written = (user: User, about: string, body: string, more: string[] = []) => [
  `From: ${user.name}`, `Subject: ${about}`, 'Date: Mon, 02 Mar 2020 10:00:00 +0000', `Message-ID: <${Math.random().toString(36).slice(2)}@elsewhere.example>`, ...more, 'MIME-Version: 1.0', 'Content-Type: text/plain; charset=utf-8', '', body, ''].join('\r\n');
const drafts = async (user: User) => (await user.messages(DRAFTS[user.kind])).filter((m) => !m.flags.includes('\\Deleted'));
const put = (user: User, raw: string) => user.elsewhere(async (d) => {
  if (!(await d.folders()).includes(DRAFTS[user.kind])) await d.do(`CREATE ${DRAFTS[user.kind]}`);
  await d.append(DRAFTS[user.kind], raw, DAY);
});
/** Other devices write a new version and remove the old one. */
const replace = (user: User, change: (raw: string) => string | null) => user.elsewhere(async (d: Device) => {
  const [old] = await d.messages(DRAFTS[user.kind]);
  const raw = change(old!.raw);
  if (raw !== null) await d.append(DRAFTS[user.kind], raw, DAY);
  await d.do(`SELECT "${DRAFTS[user.kind]}"`);
  await d.do(`UID STORE ${old!.uid} +FLAGS (\\Deleted)`);
  await d.do('EXPUNGE');
});
async function open(app: App, about: string) {
  const { page } = app;
  await page.getByRole('navigation').getByRole('link', { name: /^Drafts/ }).first().click();
  await app.row(about).click();
  const w = windows(page).last();
  await expect(subject(w)).toHaveValue(about);
  return w;
}

for (const kind of ['full', 'stalwart'] as const) {
  test(`what is begun here goes on elsewhere, and is sent here (${kind})`, async ({ app }) => {
    const { page } = app;
    const [me, you] = [new User(kind), new User()];
    await app.add(me, { undo_send_secs: 0 });
    await compose(page, you.name, 'Shared draft', 'First words');
    await expect.poll(async () => (await drafts(me)).map((m) => m.subject), { timeout: 20_000 }).toEqual(['Shared draft']);
    const [stored] = await drafts(me);
    expect(stored!.flags).toContain('\\Draft');
    expect(header(parsed(stored!.raw), 'To')).toEqual([you.name]);
    await replace(me, (raw) => raw.replaceAll('First words', 'Better words'));
    // Nobody shall go on with what is old by now.
    await expect(windows(page)).toHaveCount(0, { timeout: 15_000 });
    await toast(page).getByRole('button', { name: 'Show drafts' }).click();
    await app.row('Shared draft').click();
    await says(windows(page).last(), /^Better words\s*$/);
    await text(windows(page).last()).press('Control+Home');
    await page.keyboard.type('Now: ');
    await page.keyboard.press('Control+Enter');
    await expect.poll(async () => (await you.messages()).length, { timeout: 15_000 }).toBe(1);
    expect(textOf(parsed((await you.messages())[0]!.raw))).toBe('Now: Better words\n');
    await expect.poll(async () => (await drafts(me)).length).toBe(0);
    // For the first message of an account it takes some seconds to see whether the server files it by itself.
    await expect.poll(async () => (await me.messages(SENT[kind])).length, { timeout: 20_000 }).toBe(1);
  });
}

for (const kind of ['full', 'stalwart', 'minimal'] as const) {
  test(`a draft from elsewhere is finished here, and one that is thrown away is gone there (${kind})`, async ({ app }) => {
    const [me, you, hidden] = [new User(kind), new User(), new User()];
    await put(me, written(me, 'Begun elsewhere', 'Dear friend,', [`To: Friend <${you.name}>`, `Bcc: ${hidden.name}`]));
    await put(me, written(me, 'Never mind', 'Forget it.'));
    await app.add(me, { undo_send_secs: 0 });
    const { page } = app;
    const w = await open(app, 'Begun elsewhere');
    await expect(w.locator('[data-chip]')).toHaveText(['Friend', hidden.name]);
    await says(w, /^Dear friend,\s*$/);
    await text(w).press('Control+End');
    await page.keyboard.type(' see you there.');
    await page.keyboard.press('Control+Enter');
    for (const user of [you, hidden]) await expect.poll(async () => (await user.messages()).length, { timeout: 15_000 }).toBe(1);
    expect((await you.messages())[0]!.raw).not.toContain(hidden.name);
    await expect.poll(async () => (await drafts(me)).map((m) => m.subject), { timeout: 15_000 }).toEqual(['Never mind']);

    const again = await open(app, 'Never mind');
    await again.getByRole('button', { name: 'Discard' }).click();
    await expect.poll(async () => (await drafts(me)).length, { timeout: 15_000 }).toBe(0);
    // Second thoughts bring it back, on every device.
    await toast(page).getByRole('button', { name: 'Undo' }).click();
    await toast(page).getByRole('button', { name: 'Open' }).click();
    await says(windows(page).last(), /^Forget it\.\s*$/);
    await expect.poll(async () => (await drafts(me)).map((m) => m.subject), { timeout: 20_000 }).toEqual(['Never mind']);
  });
}

test('what both have written is kept, twice', async ({ app }) => {
  const { page } = app;
  const me = new User();
  await app.add(me);
  const w = await compose(page, 'ann@example.org', 'Two pens', 'Our words');
  await expect.poll(async () => (await drafts(me)).length, { timeout: 20_000 }).toBe(1);
  await text(w).press('Control+End');
  await page.keyboard.type(', and mine');
  await replace(me, (raw) => raw.replaceAll('Our words', 'Their words'));
  await says(w, 'Our words, and mine');
  await w.getByRole('button', { name: 'Save and close' }).click();
  await expect.poll(async () => (await drafts(me)).map((m) => textOf(parsed(m.raw)).trim()).sort(), { timeout: 20_000 }).toEqual(['Our words, and mine', 'Their words']);
});

test('sent from another device, the window for it closes here', async ({ app }) => {
  const { page } = app;
  const me = new User();
  await app.add(me);
  await compose(page, 'ann@example.org', 'Sent elsewhere', 'Done');
  await expect.poll(async () => (await drafts(me)).length, { timeout: 20_000 }).toBe(1);
  await replace(me, () => null);
  await expect(windows(page)).toHaveCount(0, { timeout: 15_000 });
  await expect(toast(page)).toContainText('The draft was continued, sent or discarded somewhere else');
  await toast(page).getByRole('button', { name: 'Show drafts' }).click();
  await expect(page.getByRole('row')).toHaveCount(0);
});
