// Writing: what goes in, from the keyboard, from other programs and from the disk, and what of it arrives.
import { rmSync, writeFileSync } from 'node:fs';
import { expect, test } from './app';
import { filesOf, header, parsed, textOf } from './parsed';
import { User } from './servers';
import { answer, attach, compose, field, letter, option, paste, subject, text, toast, windows } from './writer';

/** The only message there, as another program reads it. */
async function received(user: User) {
  await expect.poll(async () => (await user.messages()).length, { timeout: 15_000 }).toBe(1);
  return parsed((await user.messages())[0]!.raw);
}
const PIXEL = 'iVBORw0KGgoAAAANSUhEUgAAAAoAAAAKCAYAAACNMs+9AAAAFUlEQVR42mNk+M9Qz0AEYBxVSF+FABJADveWkH6oAAAAAElFTkSuQmCC';

test('without the mouse, in every script, and nothing about the program goes along', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User('stalwart')];
  await app.add(me, { undo_send_secs: 0 });
  await page.keyboard.press('c');
  await expect(field(windows(page).last(), 'To')).toBeFocused();
  await page.keyboard.type(`"Holm, Jörg" <${you.name}>,`);
  await page.keyboard.press('Tab');
  await page.keyboard.type('Grüße aus dem Hafen ⚓ 港');
  await page.keyboard.press('Tab');
  await page.keyboard.type('Lieber Jörg,');
  await page.keyboard.press('Enter');
  await page.keyboard.type('das ist ');
  await page.keyboard.press('Control+b');
  await page.keyboard.type('wichtig');
  await page.keyboard.press('Control+b');
  await page.keyboard.type(': こんにちは, שלום.');
  await page.keyboard.press('Enter');
  await page.keyboard.type('From the quay  ');
  await page.keyboard.press('Control+Enter');
  await expect(windows(page)).toHaveCount(0);
  const got = await received(you);
  expect(got.defects).toEqual([]);
  expect(got.shape).toBe('multipart/alternative(text/plain text/html)');
  expect(header(got, 'Subject')).toEqual(['Grüße aus dem Hafen ⚓ 港']);
  expect(header(got, 'To')).toEqual([`"Holm, Jörg" <${you.name}>`]);
  // Flowed text ends a line that goes on with a blank, and puts one before "From".
  expect(textOf(got).replace(/^ (?=From )/gm, '').trimEnd()).toBe('Lieber Jörg,\ndas ist wichtig: こんにちは, שלום.\nFrom the quay');
  expect(textOf(got, 'text/html')).toContain('<b>wichtig</b>');
  expect(Math.abs(Date.parse(header(got, 'Date')[0]!) - Date.now())).toBeLessThan(60_000);
  for (const name of ['Bcc', 'User-Agent', 'X-Mailer', 'X-Originating-IP']) expect(header(got, name)).toEqual([]);
  expect((await you.messages())[0]!.raw).not.toMatch(/postrider/i);
});

test('pasted from Word and from a spreadsheet, lists and tables arrive as such', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User()];
  await app.add(me, { undo_send_secs: 0 });
  const w = await compose(page, you.name, 'Numbers', '');
  const item = (words: string) => `<p class=MsoListParagraph style='text-indent:-18.0pt;mso-list:l0 level1 lfo1'><!--[if !supportLists]--><span style='font-family:Symbol'><span style='mso-list:Ignore'>·<span style='font:7.0pt "Times New Roman"'>&nbsp;&nbsp; </span></span></span><!--[endif]-->${words}<o:p></o:p></p>`;
  const office = (rules: string, body: string) => `<html xmlns:o="urn:schemas-microsoft-com:office:office"><head><meta name=Generator content="Microsoft"><style><!--${rules}--></style></head><body lang=EN-GB><!--StartFragment-->${body}<!--EndFragment--></body></html>`;
  await paste(text(w), {
    'text/plain': 'Report\n·  Crew\n·  Cargo', 'text/html': office('p.MsoNormal {margin:0cm;font-family:"Calibri",sans-serif}', `<p class=MsoNormal><b>Report</b><o:p></o:p></p>${item('Crew')}${item('Cargo')}<table class=MsoTableGrid border=1><tr>${['Captain', 'Ann'].map((words) => `<td width=301 valign=top><p class=MsoNormal>${words}<o:p></o:p></p></td>`).join('')}</tr></table><img src="file:///C:/Temp/msohtmlclip1/01/clip_image001.png">`),
  });
  await page.keyboard.press('Enter');
  await paste(text(w), {
    'text/plain': 'Ship\tCrew\nMöwe\t7', 'text/html': office('.xl65 {color:white;font-weight:700;background:#4472C4}', '<table border=0 width=128><col width=64 span=2><tr height=20><td class=xl65>Ship</td><td class=xl65>Crew</td></tr><tr><td>Möwe</td><td align=right>7</td></tr></table>'),
  });
  await expect(text(w).locator('td')).toHaveCount(6);
  await page.keyboard.press('Control+Enter');
  const got = await received(you);
  const html = textOf(got, 'text/html');
  expect(html).toMatch(/<ul[^>]*>\s*<li[^>]*>.*Crew.*<\/li>\s*<li[^>]*>.*Cargo.*<\/li>\s*<\/ul>/s);
  expect(html).toMatch(/<td[^>]*background[^>]*>.*Ship/s);
  expect(html).not.toMatch(/mso|<o:|class="?(?:Mso|xl)|file:|clip_image|<style|<meta name/i);
  expect(textOf(got)).toMatch(/- Crew\n- Cargo/);
  // In plain text as well, a row is one line.
  expect(textOf(got)).toMatch(/^Captain[ \t]+Ann$/m);
  expect(textOf(got)).toMatch(/^Möwe[ \t]+7$/m);
});

test('a picture in the text and files with any name arrive as they were chosen, whatever becomes of them on the disk', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User()];
  await app.add(me, { undo_send_secs: 0 });
  const w = await compose(page, you.name, 'Files', 'Here is the plan: ');
  await text(w).evaluate((el, pixel) => {
    const clipboardData = new DataTransfer();
    clipboardData.items.add(new File([Uint8Array.from(atob(pixel), (c) => c.charCodeAt(0))], 'image.png', { type: 'image/png' }));
    el.dispatchEvent(new ClipboardEvent('paste', { bubbles: true, cancelable: true, clipboardData }));
  }, PIXEL);
  await expect(text(w).locator('img')).toBeVisible();
  const bytes = Buffer.from(Array.from({ length: 5_000 }, (_, n) => (n * 7) % 256));
  const files = { 'план гавани – 港.pdf': bytes, "it's 50%; (final).txt": '.\r\n..\nFrom here\n', 'empty.csv': '' };
  const [plan, odd] = await attach(app, w, files);
  writeFileSync(plan!, 'something else');
  rmSync(odd!);
  await page.keyboard.press('Control+Enter');
  await expect(windows(page)).toHaveCount(0);
  const got = await received(you);
  expect(got.defects).toEqual([]);
  expect(got.shape).toBe('multipart/mixed(multipart/related(multipart/alternative(text/plain text/html) image/png) application/pdf text/plain text/csv)');
  expect(filesOf(got).map((f) => [f.name, f.content.equals(Buffer.from(files[f.name as keyof typeof files]))])).toEqual(Object.keys(files).map((name) => [name, true]));
  const picture = got.parts.find((p) => p.type === 'image/png')!;
  expect(picture.content.equals(Buffer.from(PIXEL, 'base64'))).toBe(true);
  expect(textOf(got, 'text/html')).toContain(`src="cid:${picture.id!.replace(/[<>]/g, '')}"`);
});

test('three messages at once, and the power goes: every word is there again', async ({ app }) => {
  const { page } = app;
  const me = new User();
  await app.add(me);
  await compose(page, 'ann@example.org', 'The first', 'One two three');
  await windows(page).last().getByRole('button', { name: 'Minimise' }).click();
  await compose(page, 'bob@example.org', 'The second', 'Four five six');
  await windows(page).last().getByRole('button', { name: 'Large window' }).click();
  await expect(text(windows(page).last())).toContainText('Four five six');
  await windows(page).last().getByRole('button', { name: 'Smaller window' }).click();
  await compose(page, 'cid@example.org', 'The third', 'Seven eight nine');
  // What is typed is stored within a second. Nobody waits for that before the light goes out.
  await expect(windows(page).last().getByText('Saved', { exact: true })).toBeVisible();
  await app.end('SIGKILL');
  await app.start();
  await page.getByRole('navigation').getByRole('link', { name: /^Drafts/ }).first().click();
  for (const [about, words] of [['The first', 'One two three'], ['The second', 'Four five six'], ['The third', 'Seven eight nine']] as const) {
    await app.row(about).click();
    const w = windows(page).last();
    await expect(subject(w)).toHaveValue(about);
    await expect(text(w)).toContainText(words);
    await w.getByRole('button', { name: 'Save and close' }).click();
    await expect(windows(page)).toHaveCount(0);
  }
});

test('another sender brings their signature, and the letter comes from there', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User()];
  const office = me.name.replace('@', '+office@');
  const { identities: [own] } = await app.add(me, { undo_send_secs: 0 });
  await app.call('identities.save', { ...own!, name: 'Mira Holm', signature_html: '<div>Mira</div>' });
  await app.call('identities.save', { ...own!, id: 0, name: 'Harbour Office', email: office, reply_to: 'desk@example.org', signature_html: '<div><b>The office</b>, open from 9 to 5</div>', is_default: false });
  const w = await compose(page, you.name, 'Opening hours', 'As every year.');
  await expect(text(w)).toContainText('Mira');
  await w.getByRole('button', { name: /^From / }).click();
  await page.getByRole('menuitemradio', { name: /Harbour Office/ }).click();
  await expect(text(w)).toContainText('open from 9 to 5');
  await expect(text(w)).not.toContainText('Mira');
  await expect(text(w)).toContainText('As every year.');
  await text(w).press('Control+Enter');
  const got = await received(you);
  expect(header(got, 'From')).toEqual([`Harbour Office <${office}>`]);
  expect(header(got, 'Reply-To')).toEqual(['Harbour Office <desk@example.org>']);
  expect(header(got, 'Return-Path')).toEqual([`<${office}>`]);
  expect(textOf(got)).toBe('As every year.\n\nThe office, open from 9 to 5\n');
});

test('a text that is needed again is kept as a template', async ({ app }) => {
  const { page } = app;
  await app.add(new User());
  const first = await compose(page, 'ann@example.org', 'Weekly report', 'Dear all, the numbers:');
  await option(page, first, 'Templates…');
  await page.getByRole('menuitem', { name: 'Save this text as a template…' }).click();
  const ask = page.getByRole('dialog', { name: 'Save as a template' });
  await ask.getByLabel('Name').fill('Weekly');
  await page.keyboard.press('Enter');
  await expect(toast(page)).toContainText('Template saved');
  await first.getByRole('button', { name: 'Discard' }).click();
  // Also after a restart.
  await app.end();
  await app.start();
  const second = await compose(page, 'bob@example.org', '', '');
  await option(page, second, 'Templates…');
  await page.getByRole('menuitem', { name: 'Weekly' }).click();
  await expect(subject(second)).toHaveValue('Weekly report');
  await expect(text(second)).toContainText('Dear all, the numbers:');
});

test('a link for writing fills in what it may, and nothing else', async ({ app }) => {
  const { page } = app;
  const me = new User();
  await me.deliver({
    subject: 'Write to us', from: 'Office <office@example.org>', html:
      '<a href="mailto:desk@example.org?cc=c%C3%A4cilie@example.org&amp;subject=Gr%C3%BC%C3%9Fe%0D%0ABcc:%20evil@example.org&amp;body=One%0D%0A%3Cb%3ETwo%3C/b%3E&amp;attach=/etc/passwd">Our desk</a>',
  });
  await app.add(me);
  await app.row('Write to us').click();
  await page.frameLocator('article iframe').getByText('Our desk').click();
  const w = windows(page).last();
  await expect(w.locator('[data-chip]')).toHaveText(['desk@example.org', 'cäcilie@example.org']);
  await expect(subject(w)).toHaveValue('Grüße Bcc: evil@example.org');
  await expect(text(w)).toContainText('<b>Two</b>');
  await expect(w.getByRole('button', { name: /^Remove passwd/ })).toHaveCount(0);
  await expect(field(w, 'Bcc')).toHaveCount(0);
});

test('without formatting it is text and nothing else, answers included', async ({ app }) => {
  const { page } = app;
  const [me, you] = [new User(), new User()];
  await me.deliver({ subject: 'Tide', from: `Ines <${you.name}>`, text: 'High water at noon.\n> Low water at six.' });
  await app.add(me, { undo_send_secs: 0 });
  await app.row('Tide').click();
  const w = await answer(page, 'r');
  await option(page, w, 'Plain text');
  await expect(w.locator('textarea')).toBeFocused();
  await page.keyboard.press('Control+Home');
  await page.keyboard.type('Thanks, that is a long line which has to be broken somewhere on its way because it has far more than seventy-eight characters.\n  indented');
  await page.keyboard.press('Control+Enter');
  await expect(windows(page)).toHaveCount(0);
  const got = await received(you);
  expect(got.shape).toBe('text/plain');
  // Put together again as RFC 3676 says.
  const flowed = textOf(got).replace(/ \n(?!>)/g, ' ').replace(/^ /gm, '');
  expect(flowed).toMatch(/^Thanks, that is a long line .* seventy-eight characters\.\n {2}indented\n/);
  expect(flowed).toMatch(/^On .*wrote:$/m);
  expect(flowed).toMatch(/^> ?High water at noon\.$/m);
  expect(flowed).toMatch(/^>> ?Low water at six\.$/m);
  await expect(letter(page)).toContainText('Thanks, that is a long line');
});
