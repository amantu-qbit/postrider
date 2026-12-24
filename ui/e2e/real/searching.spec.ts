// Finding mail again: by who, what, when and where, in any language, and on the server if it is not here.
import type { Page } from '@playwright/test';
import { expect, test } from './app';
import { button, listed } from './places';
import { User, type Kind, type Mail } from './servers';

const DAY = 86_400_000;
const ago = (days: number) => new Date(Date.now() - days * DAY);
const field = (page: Page) => page.getByRole('combobox', { name: 'Search mail' });
async function search(page: Page, query: string): Promise<void> {
  await page.keyboard.press('/');
  await field(page).fill(query);
  await page.keyboard.press('Enter');
}
const pdf = { name: 'Tide tables.pdf', type: 'application/pdf', content: '%PDF-1.4 nothing in it' };

test('by people, words, files, days, sizes and places, in any combination', async ({ app }) => {
  const { page } = app;
  const user = new User('full', 'find');
  await user.elsewhere(async (d) => {
    await d.create('Harbour');
    const mail: [string, Mail, number, string?][] = [
      ['INBOX', { subject: 'Invoice for the crane', from: 'Dana Whitlock <dana@whitlock.example>', text: 'Please pay by Friday.', files: [pdf] }, 3],
      ['INBOX', { subject: 'Lunch on Friday', from: 'Kofi Mensah <kofi@example.org>', headers: ['Cc: Dana Whitlock <dana@whitlock.example>'], text: 'Soup or salad?' }, 2, '\\Seen \\Flagged'],
      ['Harbour', { subject: 'Crane inspection', from: 'Port office <office@port.example>', text: 'The crane has to be inspected before the summer.' }, 400, '\\Seen'],
      ['Harbour', { subject: 'Newsletter', from: 'Port office <office@port.example>', headers: ['List-Id: Port news <news.port.example>'], text: `The port in numbers. ${'All about ships. '.repeat(4000)}` }, 30],
      ['Trash', { subject: 'Crane for sale', from: 'Shop <shop@example.com>', text: 'Only today' }, 1, '\\Seen'],
    ];
    for (const [folder, m, days, flags] of mail) await d.put(folder, m, ago(days), flags);
  });
  await app.add(user);
  await expect.poll(() => listed(page)).toEqual(['Invoice for the crane', 'Lunch on Friday']);
  const [invoice, lunch, inspection, news, sale] = ['Invoice for the crane', 'Lunch on Friday', 'Crane inspection', 'Newsletter', 'Crane for sale'];
  for (const [query, ...expected] of [
    ['crane', inspection, invoice],
    ['crane in:anywhere', sale, inspection, invoice],
    ['crane -inspection', invoice],
    ['"has to be inspected"', inspection],
    ['from:dana', invoice],
    ['from:dana OR cc:dana', invoice, lunch],
    ['{soup numbers}', lunch, news],
    ['has:attachment', invoice],
    ['filename:pdf', invoice],
    ['is:starred', lunch],
    ['is:unread', invoice, news],
    ['list:news.port.example', news],
    ['label:harbour newer_than:3m', news],
    ['in:inbox friday', invoice, lunch],
    ['older_than:1y', inspection],
    ['larger:50k', news],
    ['subject:(crane inspection)', inspection],
    ['from:port -(ships OR salad)', inspection],
  ] as [string, ...string[]][]) {
    await search(page, query);
    await expect.poll(() => listed(page), query).toEqual(expected.sort());
  }
  await search(page, 'from:nobody');
  await expect(page.getByRole('heading', { name: 'Nothing found', exact: true })).toBeVisible();
});

test('in any script, however it is written', async ({ app }) => {
  const { page } = app;
  const user = new User('full', 'find');
  const texts: [string, string][] = [
    ['Rechnung für die Straße', 'Grüße aus Köln, der Crème brûlée wegen.'], ['会议安排', '明天下午三点在上海开会，请带上报告。'], ['กำหนดการประชุม', 'พบกันพรุ่งนี้ที่ห้องประชุมใหญ่'],
    ['موعد الاجتماع', 'نلتقي غدا في المكتب'], ['Встреча завтра', 'Принесите документы на подпись.'], ['お知らせ', '来週の打ち合わせはオンラインです。'],
  ];
  for (const [subject, text] of texts) await user.deliver({ subject, text });
  await app.add(user);
  await expect.poll(async () => (await listed(page)).length).toBe(6);
  for (const [query, found] of [['strasse', 0], ['CREME BRULEE', 0], ['koln', 0], ['上海', 1], ['报告', 1], ['ประชุม', 2], ['พรุ่งนี้', 2], ['اجتماع', 3], ['المكتب', 3], ['документы', 4], ['ВСТРЕЧА', 4], ['打ち合わせ', 5], ['オンライン', 5]] as const) {
    await search(page, query);
    await expect.poll(() => listed(page), query).toEqual([texts[found]![0]]);
  }
});

for (const kind of ['full', 'minimal', 'stalwart'] satisfies Kind[]) {
  test(`${kind}: old mail whose text is not here is found on the server, and can be read`, async ({ app }) => {
    const { page } = app;
    const user = new User(kind, 'find');
    const folder = kind === 'minimal' ? 'INBOX.Old' : 'Old';
    await user.elsewhere(async (d) => {
      await d.create(folder);
      await d.put(folder, { subject: 'The summer house', text: 'The key is under the blue flowerpot.' }, ago(3000), '\\Seen');
      await d.put(folder, { subject: 'Something else', text: 'No keys and no pots here.' }, ago(2990), '\\Seen');
      await d.put(folder, { subject: 'The boat house', text: 'Its door is never locked, but mind the eighth plank.' }, ago(2980), '\\Seen');
    });
    await user.deliver({ subject: 'Today' });
    await app.add(user);
    await expect(app.row('Today')).toBeVisible();
    await search(page, 'flowerpot');
    await expect.poll(() => listed(page)).toEqual(['The summer house']);
    await app.row('The summer house').click();
    await expect(page.frameLocator('article iframe').last().getByText('under the blue flowerpot')).toBeVisible();
    // Servers with IMAP know no OR.
    await search(page, 'flowerpot OR "eighth plank"');
    await expect.poll(() => listed(page)).toEqual(['The boat house', 'The summer house']);
  });
}

test('what is offered while typing can be taken with the keyboard, and is remembered until it is to be forgotten', async ({ app }) => {
  const { page } = app;
  const user = new User('full', 'find');
  await user.deliver({ subject: 'Invoice', from: 'Dana Whitlock <dana@whitlock.example>' });
  await user.deliver({ subject: 'Lunch', from: 'Kofi Mensah <kofi@example.org>' });
  await app.add(user);
  await expect.poll(() => listed(page)).toEqual(['Invoice', 'Lunch']);
  const offers = page.getByRole('listbox', { name: 'Suggestions' }).getByRole('option');
  await page.keyboard.press('/');
  // Whoever has written is offered at once, and fewer of them with every letter.
  await page.keyboard.type('from:');
  await expect(offers).toHaveCount(2);
  await page.keyboard.type('whit');
  await expect(offers.first()).toContainText('dana@whitlock.example');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Enter');
  await expect.poll(() => listed(page)).toEqual(['Invoice']);
  await expect(field(page)).toHaveValue('from:dana@whitlock.example');
  // Narrowed down with the mouse, without knowing any of these words.
  await search(page, 'lunch');
  await expect.poll(() => listed(page)).toEqual(['Lunch']);
  await page.getByRole('toolbar', { name: 'Narrow the search' }).getByRole('button', { name: 'Has attachment' }).click();
  await expect(page.getByRole('heading', { name: 'Nothing found', exact: true })).toBeVisible();
  await expect(field(page)).toHaveValue('lunch has:attachment');

  await button(page, 'Clear search').click();
  await page.keyboard.press('/');
  // What was only the beginning of it is not offered as well.
  await expect(offers.first()).toContainText('lunch has:attachment');
  await expect(offers.nth(1)).toContainText('from:dana@whitlock.example');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Shift+Delete');
  await expect(offers.filter({ hasText: 'has:attachment' })).toHaveCount(0);
  await page.keyboard.press('Escape');
  await page.reload();
  await expect(app.row('Invoice')).toBeVisible();
  await page.keyboard.press('/');
  await expect(offers.first()).toContainText('from:dana@whitlock.example');
  await expect(offers.filter({ hasText: 'has:attachment' })).toHaveCount(0);
});
