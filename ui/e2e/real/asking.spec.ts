// What letters ask for: an answer to an invitation, a receipt, and to be rid of them.
import type { Page } from '@playwright/test';
import { expect, test } from './app';
import { User } from './servers';
import { Web } from './web';

const stamp = (days: number) => new Date(Math.floor(Date.now() / 3.6e6 + days * 24) * 3.6e6).toISOString().replace(/[-:]|\.000/g, '');
/** As calendars write it. `method`: REQUEST invites, CANCEL calls it off. With a higher `sequence` it is a day later, and answers the first one. */
function invitation(method: string, organizer: string, guest: string, sequence = 0): string {
  const day = method === 'CANCEL' ? 3 : 3 + sequence;
  const id = (n: number) => `<regatta-${n}.${guest}>`;
  const event = [
    'BEGIN:VCALENDAR', 'PRODID:-//Harbour//Calendar//EN', 'VERSION:2.0', `METHOD:${method}`, 'BEGIN:VEVENT', 'UID:regatta-1@harbour.example', `SEQUENCE:${sequence}`,
    `DTSTAMP:${stamp(0)}`, `DTSTART:${stamp(day)}`, `DTEND:${stamp(day + 0.1)}`, 'SUMMARY:Regatta', 'LOCATION:Pier 4', ...(method === 'CANCEL' ? ['STATUS:CANCELLED'] : []),
    `ORGANIZER;CN=Ines:mailto:${organizer}`, `ATTENDEE;RSVP=TRUE;PARTSTAT=NEEDS-ACTION:mailto:${guest}`, 'END:VEVENT', 'END:VCALENDAR', ''].join('\n');
  return [`From: Ines <${organizer}>`, `To: <${guest}>`, `Subject: ${method === 'CANCEL' ? 'Cancelled: ' : ''}Regatta`, `Date: ${new Date().toUTCString().replace('GMT', '+0000')}`,
    `Message-ID: ${id(sequence)}`, ...(day > 3 ? [`In-Reply-To: ${id(0)}`] : []), 'MIME-Version: 1.0', 'Content-Type: multipart/alternative; boundary="part"', '',
    '--part', 'Content-Type: text/plain; charset=utf-8', '', 'Are you coming?', '--part', `Content-Type: text/calendar; charset=utf-8; method=${method}`, '', event, '--part--', ''].join('\n');
}
const card = (page: Page) => page.getByRole('region', { name: 'Invitation' }).last();

for (const kind of ['full', 'stalwart'] as const) {
  test(`an invitation is answered with one click, and called off (${kind})`, async ({ app }) => {
    const { page } = app;
    const user = new User(kind), organizer = new User('full', 'ines');
    await app.add(user, { category_tabs: false });
    await user.deliver(invitation('REQUEST', organizer.name, user.name));
    await app.row('Regatta').click();
    await expect(card(page)).toContainText('Pier 4');
    await card(page).getByRole('button', { name: 'Yes' }).click();
    await expect(card(page).getByRole('button', { name: 'Yes' })).toHaveAttribute('aria-pressed', 'true');
    await expect.poll(async () => (await organizer.messages()).length).toBe(1);
    const { raw, subject } = (await organizer.messages())[0]!;
    expect(subject).toContain('Regatta');
    expect(raw).toMatch(/text\/calendar;[^\n]*(\n[ \t][^\n]*)*method="?REPLY/i);
    // Base64 or not, the event says who comes.
    const calendar = [...raw.matchAll(/\r\n\r\n([A-Za-z0-9+/=\r\n]{80,})/g)].map((m) => Buffer.from(m[1]!, 'base64').toString()).join('\n') + raw;
    expect(calendar.replace(/\r?\n[ \t]/g, '')).toMatch(new RegExp(`ATTENDEE;[^\\n]*PARTSTAT=ACCEPTED[^\\n]*:mailto:${user.name}`, 'i'));

    await page.keyboard.press('u');
    await user.deliver(invitation('CANCEL', organizer.name, user.name, 1));
    await app.row('Cancelled: Regatta').click();
    await expect(page.getByRole('heading', { name: 'Cancelled: Regatta', level: 3 })).toBeVisible();
    await expect(card(page).getByRole('button', { name: 'Yes' })).toHaveCount(0);
  });
}

test('an invitation that was changed later leads to the one that can be answered', async ({ app }) => {
  const { page } = app;
  const user = new User(), organizer = new User('full', 'ines');
  for (const sequence of [0, 1]) await user.deliver(invitation('REQUEST', organizer.name, user.name, sequence));
  await app.add(user, { category_tabs: false });
  await app.row('Regatta').click();
  const first = page.getByRole('region', { name: 'Invitation' }).first();
  await expect(first).toContainText('This invitation was changed later.');
  await expect(first.getByRole('button', { name: 'Yes' })).toHaveCount(0);
  await first.getByRole('button', { name: 'Show the new one' }).click();
  await card(page).getByRole('button', { name: 'Maybe' }).click();
  await expect.poll(async () => (await organizer.messages()).length).toBe(1);
  const { raw } = (await organizer.messages())[0]!;
  const parts = [...raw.matchAll(/\r\n\r\n([A-Za-z0-9+/=\r\n]{80,})/g)].map((m) => Buffer.from(m[1]!, 'base64').toString()).join('\n') + raw;
  expect(parts).toMatch(/^SEQUENCE:1\r?$/m);
});

test('who asks for a receipt gets one if the user wants it, and never two', async ({ app }) => {
  const { page } = app;
  const user = new User(), curious = new User('full', 'ines');
  await user.deliver({ from: `Ines <${curious.name}>`, subject: 'Read this', text: 'Please.', headers: [`Disposition-Notification-To: ${curious.name}`] });
  await app.add(user);
  await app.row('Read this').click();
  await expect(page.getByText('Ines would like to know that you have read this.')).toBeVisible();
  expect(await curious.messages()).toEqual([]);
  await page.getByRole('button', { name: 'Send receipt' }).click();
  await expect(page.getByText('Ines would like to know that you have read this.')).toHaveCount(0);
  await expect.poll(async () => (await curious.messages()).length).toBe(1);
  expect((await curious.messages())[0]!.raw).toMatch(/report-type="?disposition-notification/);
  // Another program of the user's does not ask again.
  await expect.poll(async () => (await user.messages())[0]?.flags).toContain('$MDNSent');
});

test('a list is left by mail, and whoever is asked to write it sees what is sent', async ({ app }) => {
  const { page } = app;
  const user = new User(), robot = new User('full', 'leave');
  await user.deliver({ from: 'Harbour News <news@example.org>', subject: 'Again', text: 'News', headers: [`List-Unsubscribe: <mailto:${robot.name}?subject=off%2042>`] });
  await app.add(user, { category_tabs: false });
  await app.row('Again').click();
  await page.getByRole('button', { name: 'Unsubscribe' }).click();
  const question = page.getByRole('dialog', { name: 'Unsubscribe from Harbour News?' });
  await expect(question).toContainText(`To: ${robot.name}`);
  await expect(question).toContainText('Subject: off 42');
  await question.getByRole('button', { name: 'Send' }).click();
  await expect(page.getByText('Unsubscribed from Harbour News')).toBeVisible();
  await expect.poll(async () => (await robot.messages()).map((m) => m.subject)).toEqual(['off 42']);
});

test('a server that checks senders is believed: one click leaves a list, and a forged sender is named', async ({ app }) => {
  const web = await Web.open();
  try {
    const { page } = app;
    const user = new User();
    const checked = (from: string, subject: string, passed: boolean, more: string[] = []) => {
      const domain = from.slice(from.indexOf('@') + 1);
      const word = passed ? 'pass' : 'fail';
      return [`Authentication-Results: mx.full.test; dkim=${word} header.d=${domain}; dmarc=${word} header.from=${domain}`, `From: <${from}>`, `Subject: ${subject}`,
        `Date: ${new Date().toUTCString().replace('GMT', '+0000')}`, `Message-ID: <${Math.random().toString(36).slice(2)}@${domain}>`, ...more, '', 'Hello', ''].join('\r\n');
    };
    // What a server writes on top of every letter is known after some of them.
    const usual = Array.from({ length: 24 }, (_, i) => checked(`somebody@place${i % 6}.example`, `Letter ${i}`, true));
    const list = ['List-Unsubscribe: <https://lists.full.test/off?you=1>', 'List-Unsubscribe-Post: List-Unsubscribe=One-Click'];
    await user.elsewhere((d) => d.store('INBOX', [...usual, checked('news@place1.example', 'News of the harbour', true, list), checked('bank@place2.example', 'Your account', false)]));
    await app.add(user, { proxy: web.proxy, category_tabs: false });
    await app.row('News of the harbour').click();
    await page.getByRole('button', { name: 'Unsubscribe' }).click();
    const question = page.getByRole('dialog', { name: 'Unsubscribe from news@place1.example?' });
    await expect(question).toContainText('No page opens.');
    await question.getByRole('button', { name: 'Unsubscribe' }).click();
    await expect(page.getByText('Unsubscribed from news@place1.example')).toBeVisible();
    expect(web.asked.map((a) => [a.method, a.url, a.body])).toEqual([['POST', 'https://lists.full.test/off?you=1', 'List-Unsubscribe=One-Click']]);
    expect(await app.opened()).toEqual([]);

    await page.keyboard.press('u');
    await app.row('Your account').click();
    await expect(page.getByText('The sender is probably forged.')).toBeVisible();
  } finally {
    web.close();
  }
});
