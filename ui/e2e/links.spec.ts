// Links in mail: what is said before one is opened that may not lead where it seems to.
import type { OpenUrlReq } from '../src/lib/ipc/client';
import { expect, open, row, test } from './demo';

const long = `${'very-long-name-of-a-site-'.repeat(2)}.${'part.'.repeat(24)}example`;
/** Every sentence that the engine has for it. */
const reasons: [host: string, warning: string][] = [
  ['meridian-cu-verify.example', 'The link shows meridian-cu.example, but leads to meridian-cu-verify.example.'],
  ['count.example', 'The link shows tidewater.example, but leads to count.example. It passes visitors on, and where they end up cannot be seen from here.'],
  ['xn--mridian-cu-d7a.example', 'The link shows meridian-cu.example, but leads to xn--mridian-cu-d7a.example. That name is made to look like meridian-cu.example.'],
  ['evil.example', 'The link shows meridian-cu.example, but leads to evil.example. What stands before the @ is only a user name.'],
  ['evil.example', 'What stands before the @ in this address is only a user name. The link leads to evil.example.'],
  ['rneridian-cu.example', 'The name of this site is made to look like meridian-cu.example. It is a different one: rneridian-cu.example.'],
  ['xn--pypal-4ve.example', 'The name of this site mixes letters of different alphabets, as if it were to be mistaken for another one. The link leads to xn--pypal-4ve.example.'],
  ['xn--80ak6aa92e.example', 'The name of this site looks like Latin letters, but they are from another alphabet. The link leads to xn--80ak6aa92e.example.'],
  ['meridian-cu.example.evil.example', 'The address begins with meridian-cu.example, but the link leads to meridian-cu.example.evil.example.'],
  ['203.0.113.7', 'This address is only a number, while web sites usually have a name. The link leads to 203.0.113.7.'],
  [long, `The link shows meridian-cu.example, but leads to ${long}.`],
];

test('every reason to hesitate is said before a link is opened, and none of them is too long', async ({ mail }) => {
  await mail.setViewportSize({ width: 480, height: 620 });
  await open(mail, '?still#/everything');
  await row(mail, 'Unusual sign-in: confirm your account').click();
  const link = mail.frameLocator('iframe').first().getByRole('link').first();
  const question = mail.getByRole('dialog', { name: 'This link may not lead where you expect' });
  for (const [host, warning] of reasons) {
    await mail.evaluate((a) => window.demo.answer('app.open_url', a), { opened: false, host, warning });
    await link.click();
    await expect(question.getByRole('paragraph')).toHaveText(warning);
    const outside = await question.evaluate((d) => {
      const box = d.getBoundingClientRect();
      return [...d.querySelectorAll('h2, p, button')].filter((e) => { const r = e.getBoundingClientRect(); return r.left < box.left || r.right > box.right || e.scrollWidth > e.clientWidth + 1; }).map((e) => e.textContent);
    });
    expect(outside).toEqual([]);
    // Return must not open it.
    await expect(question.getByRole('button', { name: 'Stay here' })).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(question).toHaveCount(0);
  }
  const opened = async () => (await mail.evaluate(() => window.demo.calls.filter((c) => c.method === 'app.open_url').map((c) => c.params)) as OpenUrlReq[]).filter((r) => r.confirmed);
  expect(await opened()).toEqual([]);

  await link.click();
  await expect(question).toContainText('The link shows www.meridian-cu.example, but leads to meridian-cu-verify.example.');
  await question.getByRole('button', { name: 'Open meridian-cu-verify.example' }).click();
  await expect.poll(opened).toMatchObject([{ url: 'https://meridian-cu-verify.example/login', confirmed: true }]);
});
