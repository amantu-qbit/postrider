// The engine encrypts what it keeps. The browser must not have a copy of what was typed that everybody can read. What is
// in the mail is part of the page here, so that is looked for in `real/trouble.spec.ts`.
import { mergeTests } from '@playwright/test';
import { compose, saves, subject, text } from './composer';
import { expect, test } from './demo';
import { kept, readable } from './profile';

mergeTests(test, kept)('the browser keeps nothing of what was typed', async ({ mail, profile }) => {
  const w = await compose(mail);
  await mail.keyboard.type('tove@boatyard.example,');
  await subject(w).fill('Kittiwake rota');
  await text(w).click();
  await mail.keyboard.type('The paraffin lasts until Thursday');
  await expect.poll(async () => (await saves(mail)).at(-1)?.html).toContain('until Thursday');
  await mail.getByRole('combobox', { name: 'Search mail' }).fill('puffins');
  await mail.keyboard.press('Enter');
  await expect.poll(() => mail.url()).toContain('search');
  await mail.getByRole('button', { name: 'Settings' }).click();
  await expect(mail.getByRole('heading', { level: 1, name: 'General' })).toBeVisible();
  await mail.context().close();
  expect(readable(profile, ['boatyard', 'Kittiwake', 'paraffin', 'until Thursday', 'puffins'])).toEqual([]);
  // What it does write can be found this way.
  expect(readable(profile, ['Postrider'])).not.toEqual([]);
});
