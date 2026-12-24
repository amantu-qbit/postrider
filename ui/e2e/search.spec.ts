// Finding mail: narrowing a search down with a click, and where a label in the suggestions leads.
import type { Page } from '@playwright/test';
import { expect, row, test } from './demo';

const field = (page: Page) => page.getByRole('combobox', { name: 'Search mail' });
const chips = (page: Page) => page.getByRole('toolbar', { name: 'Narrow the search' });
const chip = (page: Page, name: string | RegExp) => chips(page).getByRole('button', { name });
async function find(page: Page, query: string): Promise<void> {
  await page.keyboard.press('/');
  await field(page).fill(query);
  await page.keyboard.press('Enter');
  await expect(chips(page)).toBeVisible();
}

test('a search is narrowed down with a click, and says so in the field', async ({ mail }) => {
  await find(mail, 'harbour');
  await expect(chip(mail, 'Any time')).toBeVisible();
  await chip(mail, 'Has attachment').click();
  await expect(field(mail)).toHaveValue('harbour has:attachment');
  await expect(chip(mail, 'Has attachment')).toHaveAttribute('aria-pressed', 'true');
  await chip(mail, 'Unread').click();
  await expect(field(mail)).toHaveValue('harbour has:attachment is:unread');
  await chip(mail, 'Has attachment').click();
  await expect(field(mail)).toHaveValue('harbour is:unread');
  // Back through the history, step by step.
  await mail.goBack();
  await expect(field(mail)).toHaveValue('harbour has:attachment is:unread');
  // Whatever is typed is understood by the chips as well.
  await find(mail, 'in:sent older_than:2y harbour');
  await expect(chip(mail, 'Older than 2 years')).toBeVisible();
  await expect(chip(mail, 'Sent')).toBeVisible();
});

test('people are picked from what was found, or typed', async ({ mail }) => {
  await find(mail, 'chart');
  await chip(mail, 'From').click();
  const from = mail.getByRole('dialog', { name: 'From' });
  await expect(from.getByRole('combobox', { name: 'From' })).toBeFocused();
  await expect(from.getByRole('option').first()).toHaveText('Me');
  const second = from.getByRole('option').nth(1);
  await mail.keyboard.press('ArrowDown');
  await mail.keyboard.press('ArrowDown');
  await expect(second).toHaveAttribute('aria-selected', 'true');
  await mail.keyboard.press('Enter');
  await expect(from).toHaveCount(0);
  await expect(field(mail)).toHaveValue(/^from:\S+@\S+ chart$/);
  // The keyboard stays where it was, for the next one.
  await expect(chip(mail, /^From: /)).toBeFocused();
  await mail.keyboard.press('Enter');
  await from.getByRole('combobox').fill('Kofi Mensah');
  await mail.keyboard.press('Enter');
  await expect(field(mail)).toHaveValue('from:"Kofi Mensah" chart');
  await chip(mail, 'From: Kofi Mensah').click();
  await from.getByRole('button', { name: 'From anybody' }).click();
  await expect(field(mail)).toHaveValue('chart');
});

test('a time is chosen from a list or between two days', async ({ mail }) => {
  await find(mail, 'chart');
  await chip(mail, 'Any time').click();
  const dates = mail.getByRole('dialog', { name: 'Date' });
  await expect(dates.getByRole('option', { name: 'Any time' })).toBeFocused();
  await mail.keyboard.press('ArrowDown');
  await mail.keyboard.press('ArrowDown');
  await mail.keyboard.press('Enter');
  await expect(field(mail)).toHaveValue('chart newer_than:7d');
  await chip(mail, 'Past week').click();
  await dates.getByRole('option', { name: 'Between two days' }).click();
  await dates.getByLabel('First day').fill('2026-12-01');
  await dates.getByLabel('Last day').fill('2026-11-01');
  await expect(dates.getByRole('button', { name: 'Search' })).toBeDisabled();
  await dates.getByLabel('Last day').fill('2026-12-31');
  await dates.getByRole('button', { name: 'Search' }).click();
  await expect(field(mail)).toHaveValue('chart after:2026/12/01 before:2027/01/01');
  await expect(chip(mail, /^1\D+31 Dec 2026$/)).toBeVisible();
  // The form says the same.
  await chip(mail, 'More options').click();
  await expect(mail.getByLabel('First day')).toHaveValue('2026-12-01');
  await expect(mail.getByLabel('Last day')).toHaveValue('2026-12-31');
});

test('one folder or everywhere, and all accounts or one', async ({ mail }) => {
  await find(mail, 'chart');
  await chip(mail, 'All mail').click();
  await mail.getByRole('menuitemradio', { name: 'Portolano' }).click();
  await expect(field(mail)).toHaveValue('chart in:"Portolano"');
  await chip(mail, 'Portolano').click();
  await mail.getByRole('menuitemradio', { name: 'All mail, spam and trash' }).click();
  await expect(field(mail)).toHaveValue('chart in:anywhere');
  await chip(mail, 'All accounts').click();
  await mail.getByRole('menuitemradio', { name: 'Tidewater' }).click();
  await expect(chip(mail, 'Tidewater')).toBeVisible();
  await expect(mail).toHaveURL(/search/);
  // A label that was typed says where already.
  await find(mail, 'label:"Portolano" chart');
  await expect(chip(mail, 'All mail')).toHaveCount(0);
});

test('a label in the suggestions leads to it, or narrows down what was typed before it', async ({ mail }) => {
  await mail.keyboard.press('g');
  await mail.keyboard.press('l');
  await expect(field(mail)).toBeFocused();
  await expect(field(mail)).toHaveValue('label:');
  await mail.keyboard.type('porto');
  // There are people of that name as well.
  const label = mail.getByRole('option', { name: 'Portolano Label' });
  await label.click();
  await expect(mail.getByRole('link', { name: 'Portolano' })).toHaveAttribute('aria-current', 'page');
  await expect(field(mail)).toHaveValue('');
  await mail.keyboard.press('/');
  await field(mail).fill('chart porto');
  await label.click();
  await expect(field(mail)).toHaveValue('chart label:"Portolano"');
  await expect(row(mail, 'Harbour chart, second proof')).toBeVisible();
});

test('what was searched for is offered again until it is to be forgotten', async ({ mail }) => {
  for (const q of ['harbour', 'tide tables', 'grandmother']) await find(mail, q);
  await mail.keyboard.press('/');
  await field(mail).fill('');
  const recent = mail.getByRole('listbox', { name: 'Suggestions' }).getByRole('option');
  await expect(recent).toHaveText([/grandmother/, /tide tables/, /harbour/]);
  await recent.nth(1).hover();
  await recent.nth(1).getByRole('button', { name: 'Forget this search' }).click();
  await expect(recent).toHaveText([/grandmother/, /harbour/]);
  // The keyboard goes on from there: the one that took its place is marked.
  await mail.keyboard.press('ArrowUp');
  await mail.keyboard.press('Shift+Delete');
  await expect(recent).toHaveText([/harbour/]);
  await mail.keyboard.press('Enter');
  await expect(field(mail)).toHaveValue('harbour');
});

test('of a search that is not clear, the rest is looked for, and it is not offered again', async ({ mail }) => {
  await find(mail, 'harbour before:someday');
  await expect(row(mail, 'Harbour chart, second proof')).toBeVisible();
  await expect(mail.getByText('Unknown date. Write it like after:2026/12/24. This is what was found with the rest.')).toBeVisible();
  await find(mail, 'nothing-has-this before:someday');
  await expect(mail.getByRole('heading', { name: 'This search is not clear' })).toBeVisible();
  await mail.keyboard.press('/');
  await field(mail).fill('');
  await expect(mail.getByRole('option')).toHaveCount(0);
});
