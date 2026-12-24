// Answers and forwarded mail: who gets them, what goes along, and what other devices see of it.
import { expect, test } from './app';
import { filesOf, header, parsed, textOf } from './parsed';
import { User } from './servers';
import { answer, compose, field, letter, subject, text, toast, windows } from './writer';

const id = () => `<${Math.random().toString(36).slice(2)}@example.org>`;
const now = () => new Date().toUTCString().replace('GMT', '+0000');
const PIXEL = 'iVBORw0KGgoAAAANSUhEUgAAAAoAAAAKCAYAAACNMs+9AAAAFUlEQVR42mNk+M9Qz0AEYBxVSF+FABJADveWkH6oAAAAAElFTkSuQmCC';

test('an answer to all goes to everybody else once, and other devices see that it was answered', async ({ app }) => {
  const { page } = app;
  const [me, ann, bob, cid] = [new User(), new User('full', 'ann'), new User('stalwart', 'bob'), new User('minimal', 'cid')];
  const original = id();
  await me.deliver([
    `From: Ann <${ann.name}>`, `To: Me <${me.name}>, "Bob, jun." <${bob.name}>`, `Cc: ${cid.name}, ANN <${ann.name.toUpperCase()}>`, 'Subject: AW: Harbour fee', `Date: ${now()}`,
    `Message-ID: ${original}`, 'References: <root@example.org> <second@example.org>', 'MIME-Version: 1.0', 'Content-Type: text/plain; charset=utf-8', '', 'Who pays?', ''].join('\n'));
  await app.add(me, { undo_send_secs: 0 });
  await app.row('Harbour fee').click();
  const w = await answer(page, 'a');
  await expect(w.locator('[data-chip]')).toHaveText(['Ann', 'Bob, jun.', cid.name]);
  await page.keyboard.type('I do.');
  await page.keyboard.press('Control+Enter');
  for (const user of [ann, bob, cid]) await expect.poll(async () => (await user.messages()).length, { timeout: 15_000 }).toBe(1);
  const got = parsed((await bob.messages())[0]!.raw);
  expect(header(got, 'Subject')).toEqual(['Re: Harbour fee']);
  expect(header(got, 'In-Reply-To')).toEqual([original]);
  expect(header(got, 'References')).toEqual([`<root@example.org> <second@example.org> ${original}`]);
  expect(header(got, 'To')).toEqual([`Ann <${ann.name}>, "Bob, jun." <${bob.name}>`]);
  expect(header(got, 'Cc')).toEqual([cid.name]);
  expect(textOf(got)).toMatch(/^I do\.\n\nOn .* Ann <.*> wrote:\n\n> Who pays\?\n$/);
  await expect.poll(async () => (await me.messages())[0]!.flags).toContain('\\Answered');
  expect((await me.messages()).length).toBe(1);
});

test('forwarded, the picture in the text and the files are the same, and the letter is marked', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User('stalwart')];
  const plan = Buffer.from(Array.from({ length: 3_000 }, (_, n) => (n * 13) % 256));
  await me.deliver([
    'From: Ines Carvalho <ines@example.org>', `To: <${me.name}>`, 'Subject: =?utf-8?Q?Der_Plan_f=C3=BCr_morgen?=', `Date: ${now()}`, `Message-ID: ${id()}`, 'MIME-Version: 1.0', 'Content-Type: multipart/mixed; boundary="m"', '',
    '--m', 'Content-Type: multipart/related; boundary="r"', '', '--r', 'Content-Type: text/html; charset=utf-8', '', '<p>See <img src="cid:pic@here" alt="the pier"> here</p>',
    '--r', 'Content-Type: image/png', 'Content-Transfer-Encoding: base64', 'Content-ID: <pic@here>', 'Content-Disposition: inline; filename="pier.png"', '', PIXEL, '--r--',
    '--m', 'Content-Type: application/pdf', 'Content-Transfer-Encoding: base64', "Content-Disposition: attachment; filename*=utf-8''Pl%C3%A4ne%20%E6%B8%AF.pdf", '', plan.toString('base64').replace(/.{76}/g, '$&\n'), '--m--', ''].join('\n'));
  await app.add(me, { undo_send_secs: 0 });
  await app.row('Der Plan').click();
  const w = await answer(page, 'f');
  await expect(w.getByRole('button', { name: 'Remove Pläne 港.pdf' })).toBeVisible();
  await page.keyboard.type(`${you.name},`);
  await text(w).press('Control+Home');
  await page.keyboard.type('What do you think?');
  await page.keyboard.press('Control+Enter');
  await expect.poll(async () => (await you.messages()).length, { timeout: 15_000 }).toBe(1);
  const got = parsed((await you.messages())[0]!.raw);
  expect(header(got, 'Subject')).toEqual(['Fwd: Der Plan für morgen']);
  expect(filesOf(got).map((f) => [f.name, f.content.equals(plan)])).toEqual([['Pläne 港.pdf', true]]);
  const picture = got.parts.find((p) => p.type === 'image/png')!;
  expect(picture.content.equals(Buffer.from(PIXEL, 'base64'))).toBe(true);
  expect(textOf(got, 'text/html')).toContain(`src="cid:${picture.id!.replace(/[<>]/g, '')}"`);
  expect(textOf(got)).toMatch(/^What do you think\?\n.*From: Ines Carvalho <ines@example\.org>\n.*See .* here/s);
  await expect.poll(async () => (await me.messages())[0]!.flags).toContain('$Forwarded');
});

test('as an attachment, a letter stays as it was', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User()];
  await me.deliver([
    'From: Ines <ines@example.org>', `To: <${me.name}>`, 'Subject: Odd one', `Date: ${now()}`, `Message-ID: ${id()}`, 'X-Long: ' + 'abc '.repeat(40), 'MIME-Version: 1.0', 'Content-Type: text/plain; charset=iso-8859-1', 'Content-Transfer-Encoding: quoted-printable', '',
    'Gr=FC=DFe =', ' and trailing blanks=20', '.', '..', ''].join('\n'));
  await app.add(me, { undo_send_secs: 0 });
  await app.row('Odd one').click();
  await expect(letter(page)).toBeVisible();
  await page.locator('article').getByRole('button', { name: /^More/ }).click();
  await page.getByRole('menuitem', { name: 'Forward as attachment' }).click();
  const w = windows(page).last();
  await expect(w.getByRole('button', { name: 'Remove Odd one.eml' })).toBeVisible();
  await field(w, 'To').fill(`${you.name},`);
  await text(w).press('Control+Enter');
  await expect.poll(async () => (await you.messages()).length, { timeout: 15_000 }).toBe(1);
  const [original] = await me.messages(), [got] = await you.messages();
  expect(parsed(got!.raw).shape).toBe('multipart/mixed(multipart/alternative(text/plain text/html) message/rfc822)');
  expect(got!.raw).toContain(original!.raw);
});

test('one account answers the other like somebody else would', async ({ app }) => {
  const { page } = app;
  const [work, home] = [new User('full', 'work'), new User('stalwart', 'home')];
  await app.add(work, { undo_send_secs: 0 });
  await app.add(home, { undo_send_secs: 0 });
  await compose(page, home.name, 'Do not forget the keys', 'They are on the table.');
  await page.keyboard.press('Control+Enter');
  await app.row('Do not forget the keys').click();
  const w = await answer(page, 'r');
  await expect(w.getByRole('button', { name: new RegExp(`^From .*${home.name}`) })).toBeVisible();
  await expect(w.locator('[data-chip]')).toHaveCount(1);
  await page.keyboard.type('Thank you, me.');
  await page.keyboard.press('Control+Enter');
  await expect.poll(async () => (await work.messages()).map((m) => m.subject), { timeout: 15_000 }).toEqual(['Re: Do not forget the keys']);
  const got = parsed((await work.messages())[0]!.raw);
  expect(header(got, 'From')[0]).toContain(home.name);
  expect(header(got, 'To')[0]).toContain(work.name);
});

test('what was sent goes out again as a new message, with its files', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User()];
  await me.elsewhere((d) => d.append('Sent', [
    `From: <${me.name}>`, 'To: ann@example.org', 'Bcc: secret@example.org', 'Subject: Invitation', `Date: ${now()}`, 'Message-ID: <old-one@example.org>', 'In-Reply-To: <asked@example.org>', 'MIME-Version: 1.0', 'Content-Type: multipart/mixed; boundary="m"', '',
    '--m', 'Content-Type: text/plain; charset=utf-8', '', 'Please come.', '--m', 'Content-Type: text/csv', 'Content-Disposition: attachment; filename="guests.csv"', '', 'Ann;Bob', '--m--', ''].join('\r\n'), '02-Mar-2020 10:00:00 +0000'));
  await app.add(me, { undo_send_secs: 0 });
  await page.getByRole('navigation').getByRole('link', { name: 'Sent' }).first().click();
  await app.row('Invitation').click();
  await expect(letter(page)).toBeVisible();
  await expect(page.locator('article')).toContainText('to ann, bcc: secret');
  await page.locator('article').getByRole('button', { name: /^More/ }).click();
  await page.getByRole('menuitem', { name: 'Edit as new' }).click();
  const w = windows(page).last();
  await expect(subject(w)).toHaveValue('Invitation');
  await expect(w.getByRole('button', { name: 'Remove guests.csv' })).toBeVisible();
  for (const chip of ['ann@example.org', 'secret@example.org']) await w.getByRole('button', { name: `Remove ${chip}` }).click();
  await field(w, 'To').fill(`${you.name},`);
  await text(w).press('Control+Enter');
  await expect(toast(page)).toContainText('Sent');
  await expect.poll(async () => (await you.messages()).length, { timeout: 15_000 }).toBe(1);
  const got = parsed((await you.messages())[0]!.raw);
  expect(header(got, 'In-Reply-To')).toEqual([]);
  expect(header(got, 'Message-ID')[0]).not.toBe('<old-one@example.org>');
  expect(textOf(got)).toContain('Please come.');
  expect(filesOf(got).map((f) => [f.name, f.content.toString()])).toEqual([['guests.csv', 'Ann;Bob']]);
});
