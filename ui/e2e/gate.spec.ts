// What stands in front of the mail when its store cannot be opened.
import { expect, open, test } from './demo';

for (const [state, heading, result] of [
  ['key_missing', 'The key to your mail is missing', 'The keychain still does not give out the key.'],
  ['damaged', 'The mail on this device is damaged', 'The database still cannot be read.'],
] as const) {
  test(`trying again says whether it helped (${state})`, async ({ mail }) => {
    await open(mail, `?still&store=${state}`);
    await expect(mail.getByRole('heading', { name: heading })).toBeVisible();
    const again = mail.getByRole('button', { name: 'Try again' });
    // Behind it comes the place for messages at the edge.
    const said = mail.getByRole('status').first();
    await again.click();
    await expect(said).toContainText(result);
    // The second time says it anew, and the button keeps the keyboard.
    await mail.evaluate(() => window.demo.hold('app.bootstrap'));
    await mail.keyboard.press('Enter');
    await expect(said).toHaveText('');
    await mail.evaluate(() => window.demo.release('app.bootstrap'));
    await expect(said).toContainText(result);
    // When the shell tells that it is open now, nobody has to try.
    await mail.evaluate(() => window.demo.store('open'));
    await expect(mail.getByRole('row').first()).toBeVisible();
  });
}

test('starting over needs a second look, and says what is lost', async ({ mail }) => {
  await open(mail, '?still&store=damaged');
  await mail.getByRole('button', { name: 'Start over' }).click();
  const question = mail.getByRole('dialog', { name: 'Erase this device and start over?' });
  await expect(question).toContainText('What exists only here is lost for good');
  await question.getByRole('button', { name: 'Cancel' }).click();
  expect(await mail.evaluate(() => window.demo.calls.filter((c) => c.method === 'app.reset'))).toEqual([]);
});

test('damage that shows later is said once and for all, with the way out of it', async ({ mail }) => {
  await open(mail, '?still');
  await mail.evaluate(() => window.demo.fail('threads.get', { kind: 'storage', message: 'The local database is damaged' }, 1));
  await mail.getByRole('row').first().click();
  await expect(mail.getByRole('heading', { name: 'This conversation could not be opened' })).toBeVisible();
  // The rest goes on as before.
  await mail.goBack();
  await mail.getByRole('row').nth(1).click();
  await expect(mail.locator('article').first()).toBeVisible();
  const line = mail.locator('.line[role=status]');
  await expect(line).toContainText('Some of the mail on this device is damaged');
  await line.getByRole('button', { name: 'What now?' }).click();
  const said = mail.getByRole('dialog', { name: 'Some of the mail on this device is damaged' });
  await expect(said).toContainText('What exists only here is lost with that');
  await said.getByRole('button', { name: 'Go to the settings' }).click();
  await expect(mail.getByRole('heading', { name: 'Erase this device' })).toBeVisible();
});
