import { expect, open, row, test } from './demo';

test('archives from the keyboard and takes it back', async ({ mail }) => {
  const first = row(mail, 'Harbour chart, second proof');
  await expect(first).toBeVisible();
  await mail.keyboard.press('j');
  await mail.keyboard.press('e');
  await expect(mail.getByText('Archived', { exact: false })).toBeVisible();
  await expect(mail.getByRole('row').filter({ hasText: 'Harbour chart, second proof' })).toHaveCount(0);
  await mail.keyboard.press('z');
  await expect(row(mail, 'Harbour chart, second proof')).toBeVisible();
});

test('shows a message in a frame without scripts and marks it as read', async ({ mail }) => {
  await row(mail, 'Saturday?').click();
  await expect(mail.getByRole('heading', { name: 'Saturday?' })).toBeVisible();
  const frame = mail.locator('article iframe').last();
  await expect(frame).toBeVisible();
  expect(await frame.getAttribute('sandbox')).not.toContain('allow-scripts');
  await expect.poll(() => mail.evaluate(() => window.demo.calls.some((c) => c.method === 'actions.apply'))).toBe(true);
  await mail.keyboard.press('u');
  await expect(mail.getByRole('row').first()).toBeVisible();
});

test('can be answered before it is on the screen', async ({ mail }) => {
  await mail.evaluate(() => window.demo.slow('threads.get', 900));
  await row(mail, 'Saturday?').click();
  await mail.keyboard.press('r');
  // Nothing else happens to the mail because of what is typed too early.
  await mail.keyboard.press('e');
  await expect(mail.locator('[data-composer]').getByRole('textbox', { name: 'Message' })).toBeFocused();
  await expect(mail.getByRole('heading', { level: 1, name: 'Saturday?' })).toBeVisible();
  expect(await mail.evaluate(() => window.demo.calls.filter((c) => c.method === 'actions.apply' && (c.params as { action: { type: string } }).action.type === 'archive'))).toEqual([]);
});

test('says what the server refused, and what it said', async ({ mail }) => {
  await mail.evaluate(() => window.demo.emit({ type: 'action_failed', account_id: 1, action: { type: 'archive' }, thread_ids: [1, 2], error: { kind: 'permission', message: 'The server does not allow it.', detail: 'NO [NOPERM] Permission denied' } }));
  await expect(mail.getByText('Could not archive 2 conversations. The server does not allow it.')).toBeVisible();
  await mail.getByRole('button', { name: 'Details' }).click();
  await expect(mail.getByText('NO [NOPERM] Permission denied')).toBeVisible();
});

test('says "nothing found" only when the server was asked as well', async ({ mail }) => {
  await mail.evaluate(() => window.demo.coverage('partial'));
  await mail.keyboard.press('/');
  await mail.keyboard.type('zebra');
  await mail.keyboard.press('Enter');
  await expect(mail.getByRole('heading', { name: 'Nothing found on this device' })).toBeVisible();
  await mail.evaluate(() => window.demo.coverage('loading'));
  await expect(mail.getByRole('heading', { name: 'Searching on the server' })).toBeVisible();
  await mail.evaluate(() => window.demo.coverage('complete'));
  await expect(mail.getByRole('heading', { name: 'Nothing found', exact: true })).toBeVisible();
});

test('mail that did not leave stays visible until it is dealt with', async ({ mail }) => {
  await open(mail, '?still#/scheduled');
  await mail.evaluate(() => window.demo.delivery('uncertain', 'sent'));
  await row(mail, 'Pilot books on Wednesday').click();
  await mail.getByRole('button', { name: 'Send now' }).click();
  await expect(mail.getByText('Perhaps not sent.')).toBeVisible();
  await expect(mail.getByRole('link', { name: /Outbox/ }).or(mail.getByRole('button', { name: /Outbox/ })).first()).toBeVisible();
  // Sending again could deliver it twice, so that needs a second look.
  await mail.getByRole('button', { name: 'Send again' }).click();
  await mail.getByRole('dialog').getByRole('button', { name: 'Send again' }).click();
  await expect(mail.getByText('Perhaps not sent.')).toHaveCount(0);
});

test('a locked store shows nothing but the way in', async ({ mail }) => {
  await open(mail, '?still&store=locked#/inbox');
  await expect(mail.getByRole('heading', { name: 'Your mail is locked' })).toBeVisible();
  await expect(mail.getByRole('row')).toHaveCount(0);
  await mail.getByLabel('Passphrase').fill('wrong');
  await mail.keyboard.press('Enter');
  await expect(mail.getByRole('alert')).toHaveText('That is not the passphrase. Try again.');
  await mail.getByLabel('Passphrase').fill('demo');
  await mail.keyboard.press('Enter');
  await expect(mail.getByRole('row').first()).toBeVisible();
});

test('who has forgotten the passphrase can start over', async ({ mail }) => {
  await open(mail, '?still&store=locked#/inbox');
  await mail.getByRole('button', { name: 'I have forgotten it' }).click();
  const question = mail.getByRole('dialog', { name: 'Erase this device and start over?' });
  await expect(question).toBeVisible();
  await question.getByRole('button', { name: 'Cancel' }).click();
  await expect(mail.getByRole('heading', { name: 'Your mail is locked' })).toBeVisible();
  // What goes wrong is said as well.
  await mail.evaluate(() => window.demo.fail('app.reset', { kind: 'internal', message: 'The files are in use.' }));
  await mail.getByRole('button', { name: 'I have forgotten it' }).click();
  await question.getByRole('button', { name: 'Erase and start over' }).click();
  await expect(mail.getByText('The files are in use.')).toBeVisible();
  await mail.waitForTimeout(300);
  await expect(mail.getByText('The files are in use.')).toBeVisible();
});
