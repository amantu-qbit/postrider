// Chinese, Japanese and Korean are written with an input method. While it puts a character together, Enter takes
// what it offers and Escape gives that up, and neither is meant for the program. WebKit sends the last of these
// keys when the character is finished already, and only its number says whose it was.
import type { Locator, Page } from '@playwright/test';
import { calls } from './composer';
import { expect, open, row, test } from './demo';

const last = (field: Locator, key: string) => field.evaluate((e, key) => {
  e.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
  e.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
  e.dispatchEvent(new KeyboardEvent('keydown', { key, keyCode: 229, bubbles: true, cancelable: true }));
}, key);
const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const field = (page: Page, name: string) => page.getByRole('textbox', { name, exact: true });

// Every one of them ends with the same key pressed by the user, which does what the other one must not do.

test('the search does not start with half a word', async ({ mail }) => {
  const search = mail.getByRole('combobox', { name: 'Search mail' });
  await search.fill('Saturday');
  await last(search, 'Enter');
  await mail.waitForTimeout(200);
  expect(mail.url()).not.toContain('search');
  await search.press('Enter');
  await expect.poll(() => mail.url()).toContain('search');
});

test('nor is it narrowed down to half a name', async ({ mail }) => {
  await open(mail, '?still#/inbox');
  await mail.getByRole('combobox', { name: 'Search mail' }).fill('Saturday');
  await mail.keyboard.press('Enter');
  await button(mail, 'From').click();
  const from = mail.getByRole('combobox', { name: 'From' });
  await from.fill('Kofi');
  await last(from, 'Enter');
  await last(from, 'Escape');
  await expect(from).toBeVisible();
  await from.press('Enter');
  await expect(from).toHaveCount(0);
  await expect(mail.getByRole('combobox', { name: 'Search mail' })).toHaveValue('from:Kofi Saturday');
});

test('no command is run', async ({ mail }) => {
  await mail.keyboard.press('Control+k');
  const find = mail.getByRole('dialog').locator('input');
  await find.fill('settings');
  await last(find, 'Enter');
  await expect(find).toBeVisible();
  await find.press('Enter');
  await expect(find).toHaveCount(0);
});

test('nothing is moved, and the list of folders stays open', async ({ mail }) => {
  await row(mail, 'Saturday?').getByRole('checkbox').click();
  await mail.keyboard.press('v');
  const find = field(mail, 'Find a folder');
  await last(find, 'Enter');
  await last(find, 'Escape');
  await expect(find).toBeVisible();
  expect(await calls(mail, 'actions.apply')).toEqual([]);
  await find.press('Enter');
  await expect.poll(() => calls(mail, 'actions.apply')).toHaveLength(1);
});

test('a filter stays open, and gets no label', async ({ mail }) => {
  await open(mail, '?still#/settings/filters');
  await button(mail, 'New filter').click();
  await mail.getByLabel('In the account').selectOption({ label: 'Tidewater' });
  await button(mail, 'Add a label').click();
  const find = mail.getByRole('combobox', { name: 'Find a label' });
  await find.fill('Contracts');
  await last(find, 'Enter');
  await last(find, 'Escape');
  await expect(find).toBeVisible();
  await find.press('Enter');
  await expect(find).toHaveCount(0);
  await button(mail, 'Remove label Contracts').click();
  await mail.getByLabel('In the account').selectOption({ label: 'All accounts' });

  await last(field(mail, 'Subject'), 'Escape');
  await expect(field(mail, 'Subject')).toBeVisible();
  await field(mail, 'Subject').press('Escape');
  await expect(field(mail, 'Subject')).toHaveCount(0);
});

test('a window stays open, and what is looked for stays in its field', async ({ mail }) => {
  await open(mail, '?still#/settings/contacts');
  await button(mail, 'New contact').click();
  await last(field(mail, 'Name'), 'Escape');
  await expect(field(mail, 'Name')).toBeVisible();
  await field(mail, 'Name').press('Escape');
  await expect(field(mail, 'Name')).toHaveCount(0);

  const find = mail.getByRole('searchbox');
  await find.fill('Dana');
  await last(find, 'ArrowDown');
  await last(find, 'Escape');
  await expect(find).toBeFocused();
  await expect(find).toHaveValue('Dana');
  await find.press('Escape');
  await expect(find).toHaveValue('');
});

test('setting up an account does not go back a step', async ({ mail }) => {
  await open(mail, '?empty&still');
  await mail.getByLabel('Email address').fill('robin@nothing.example');
  await mail.keyboard.press('Enter');
  await button(mail, 'Set up by hand').click();
  const heading = mail.getByRole('heading', { level: 1, name: 'Set up by hand' });
  await expect(heading).toBeVisible();
  await last(mail.getByLabel('Email address'), 'Escape');
  await expect(heading).toBeVisible();
  await mail.getByLabel('Email address').press('Escape');
  await expect(heading).toHaveCount(0);
});
