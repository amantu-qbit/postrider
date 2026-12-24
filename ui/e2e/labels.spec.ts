// Labels and folders of conversations, and what is known about the people in a message.
import type { Locator, Page } from '@playwright/test';
import type { ProviderCaps } from '../src/lib/ipc/client';
import { expect, open, row, test } from './demo';

const everything: ProviderCaps = {
  multi_mailbox: true, keywords: true, push: true, server_search: true, server_threads: true, quota: true, submission: true, auto_saves_sent: true, vacation: true, create_mailboxes: true, drop_box: false, features: [],
};
/** The tabs of the inbox come after the folders. */
const tabs = ['Social', 'Promotions', 'Updates', 'Forums'].map((t) => `${t} tab of the inbox`);
const applied = (page: Page) => page.evaluate(() => window.demo.calls.filter((c) => c.method === 'actions.apply').map((c) => (c.params as { action: { type: string } }).action).filter((a) => a.type !== 'mark_read'));

test('a folder has no x where mail is in one folder at a time', async ({ mail }) => {
  await row(mail, 'Harbour chart, second proof').click();
  const title = mail.getByRole('heading', { name: 'Harbour chart, second proof' }).locator('..');
  await expect(title.getByText('Inbox', { exact: true })).toBeVisible();
  await expect(title.getByRole('button', { name: 'Remove label Inbox' })).toHaveCount(0);
  await title.getByRole('button', { name: 'Remove label Portolano' }).click();
  await expect(title.getByText('Portolano', { exact: true })).toHaveCount(0);
  await expect(title.getByText('Inbox', { exact: true })).toBeVisible();
});

test('where mail can have many labels, taking off the inbox archives it', async ({ mail }) => {
  await mail.evaluate((caps) => window.demo.stored({ account: { id: 2, caps } }), everything);
  await row(mail, 'Harbour chart, second proof').click();
  await mail.getByRole('button', { name: 'Remove label Inbox' }).click();
  await expect(mail.getByText('Conversation archived')).toBeVisible();
  expect(await applied(mail)).toEqual([{ type: 'archive' }]);
});

test('mail with labels can be moved to every place where it is not', async ({ mail }) => {
  await mail.evaluate((caps) => window.demo.stored({ account: { id: 2, caps } }), everything);
  const chart = row(mail, 'Harbour chart, second proof');
  const places = mail.getByRole('listbox', { name: 'Folders' }).getByRole('option');
  await chart.getByRole('checkbox').click();
  await mail.keyboard.press('v');
  await expect(places).toHaveText(['Code', 'Contracts', 'Portolano', 'Archive', 'Spam', 'Trash', ...tabs]);
  await mail.keyboard.type('inbox');
  await expect(mail.getByText('Already in “Inbox”.')).toBeVisible();
  await expect(mail.getByRole('button', { name: /Create/ })).toHaveCount(0);
  await mail.getByLabel('Find a folder').fill('');
  await places.filter({ hasText: 'Archive' }).click();
  await expect(chart).toHaveCount(0);
  // Found again elsewhere, it can go back.
  await mail.keyboard.press('/');
  await mail.keyboard.type('harbour chart');
  await mail.keyboard.press('Enter');
  await chart.getByRole('checkbox').click();
  await mail.keyboard.press('v');
  await expect(places.filter({ hasText: 'Archive' })).toHaveCount(0);
  await places.filter({ hasText: 'Inbox' }).click();
  await expect(mail.getByText('Conversation moved to Inbox')).toBeVisible();
});

test('the label that is open is ticked, and can be taken off', async ({ mail }) => {
  await mail.getByRole('navigation', { name: 'Mailboxes' }).getByRole('link', { name: 'Portolano' }).click();
  await expect(mail.getByRole('row').filter({ hasText: 'Statement' })).toHaveCount(0);
  const chart = row(mail, 'Harbour chart, second proof');
  await chart.getByRole('checkbox').click();
  await mail.keyboard.press('l');
  const labels = mail.getByRole('listbox', { name: 'Labels' });
  await expect(labels.getByRole('option', { name: 'Portolano' })).toHaveAttribute('aria-selected', 'true');
  await expect(labels.getByRole('option', { name: 'Contracts' })).toHaveAttribute('aria-selected', 'false');
  await labels.getByRole('option', { name: 'Portolano' }).click();
  // It leaves the list, so there is nothing more to choose for it. It can be taken back.
  await expect(labels).toHaveCount(0);
  await expect(chart).toHaveCount(0);
  await expect(mail.getByText('Label Portolano removed')).toBeVisible();
  await mail.getByRole('button', { name: 'Undo' }).click();
  await expect(chart).toBeVisible();
});

test('the details open although an address is there twice', async ({ mail }) => {
  await mail.evaluate(() => window.demo.receive('Twice', 'Hello', undefined, [{ name: 'Proofs', email: 'proofs@tidewater.example' }, { name: null, email: 'proofs@tidewater.example' }, { name: null, email: '' }, { name: null, email: '' }]));
  await row(mail, 'Twice').click();
  await mail.getByRole('button', { name: /^to Proofs/ }).click();
  await expect(mail.getByRole('dialog', { name: 'Details' }).getByText('proofs@tidewater.example')).toHaveCount(2);
});

test('somebody who is blocked stays blocked as a contact', async ({ mail }) => {
  await mail.evaluate(() => window.demo.receive('Offer of the week', 'Buy now', { name: 'Pushy Shop', email: 'offers@pushy.example' }));
  await row(mail, 'Offer of the week').click();
  await mail.getByRole('article').getByRole('button', { name: 'More' }).click();
  await mail.getByRole('menuitem', { name: 'Block Pushy Shop' }).click();
  await mail.getByRole('dialog').getByRole('button', { name: 'Block' }).click();
  await expect(mail.getByText('offers@pushy.example is blocked')).toBeVisible();
  await mail.getByRole('article').getByRole('button', { name: 'More' }).click();
  await expect(mail.getByRole('menuitem', { name: 'Unblock Pushy Shop' })).toBeVisible();
  await mail.keyboard.press('Escape');
  await mail.getByRole('button', { name: 'About Pushy Shop' }).click();
  await mail.getByRole('menuitem', { name: 'Add to contacts' }).click();
  await expect(mail.getByText('Pushy Shop is in your contacts')).toBeVisible();
  await mail.evaluate(() => { location.hash = '#/settings/contacts'; });
  await mail.getByRole('searchbox', { name: 'Find a contact' }).fill('pushy');
  await expect(row(mail, 'Pushy Shop')).toContainText('Blocked');
});

test('a label called like a state is found by its name', async ({ mail }) => {
  await mail.getByRole('button', { name: 'New label or folder in Tidewater' }).click();
  await mail.getByRole('menuitem', { name: 'New label' }).click();
  await mail.getByRole('dialog').getByLabel('Name').fill('Read');
  await mail.getByRole('dialog').getByRole('button', { name: 'Create' }).click();
  await expect(mail.getByRole('dialog')).toHaveCount(0);
  await row(mail, 'Contract for the archive project').getByRole('checkbox').click();
  await mail.keyboard.press('l');
  await mail.getByRole('listbox', { name: 'Labels' }).getByRole('option', { name: 'Read' }).click();
  await mail.keyboard.press('Escape');
  await mail.keyboard.press('/');
  await mail.keyboard.type('contract rea');
  await mail.getByRole('option', { name: 'Read' }).click();
  await expect(row(mail, 'Contract for the archive project')).toBeVisible();
  await expect(mail.getByRole('row')).toHaveCount(1);
  await expect(mail.getByRole('combobox', { name: 'Search mail' })).toHaveValue('contract label:"Read"');
});

test('the buttons of a note are beside its text, and below it only where there is no room for two', async ({ mail }) => {
  const note = mail.locator('.toast').last();
  // In the note, because that moves while it appears.
  const place = (of: Locator) => of.evaluate((e) => ({ y: Math.round(e.getBoundingClientRect().top - e.closest('.toast')!.getBoundingClientRect().top), height: (e as HTMLElement).offsetHeight }));
  await row(mail, 'Saturday?').getByRole('checkbox').click();
  await mail.keyboard.press('e');
  await expect(note).toContainText('Conversation archived');
  expect((await place(note)).height).toBeLessThan(50);
  await mail.keyboard.press('z');
  await expect(row(mail, 'Saturday?')).toBeVisible();
  await mail.setViewportSize({ width: 380, height: 700 });
  // The window tells of its new size with the next frame, and that closes what is open.
  await mail.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  await mail.keyboard.press('v');
  await expect(mail.getByLabel('Find a folder')).toBeFocused();
  await mail.keyboard.type('soc');
  await mail.keyboard.press('Enter');
  await expect(note).toContainText('Conversation moved to Social');
  const [text, first, second] = [await place(note.getByText('Conversation moved to Social')), await place(note.getByRole('button', { name: 'Always for this sender' })), await place(note.getByRole('button', { name: 'Undo' }))];
  expect(text.height).toBeLessThan(32);
  expect(first.y).toBeGreaterThan(text.y + 20);
  expect(second.y).toBe(first.y);
});

test('mail goes into another tab by keyboard, and so does what its sender writes later', async ({ mail }) => {
  const places = mail.getByRole('listbox', { name: 'Folders' }).getByRole('option');
  await row(mail, 'Saturday?').getByRole('checkbox').click();
  await mail.keyboard.press('v');
  await mail.keyboard.type('soc');
  await expect(places).toHaveText(['Social tab of the inbox']);
  await mail.keyboard.press('Enter');
  await expect(mail.getByText('Conversation moved to Social')).toBeVisible();
  await expect(row(mail, 'Saturday?')).toHaveCount(0);
  await expect(mail.getByText('1 selected')).toHaveCount(0);
  await mail.getByRole('button', { name: 'Always for this sender' }).click();
  await expect(mail.getByText('Mail from this sender goes to Social from now on')).toBeVisible();
  await mail.evaluate(() => window.demo.receive('Sunday?', 'Or the day after.'));
  await mail.getByRole('tab', { name: /^Social/ }).click();
  await expect(row(mail, 'Sunday?')).toBeVisible();
  await expect(row(mail, 'Saturday?')).toBeVisible();
  // One step back: it stays where it is, but the next one does not follow it.
  await mail.keyboard.press('z');
  await expect(mail.getByText(/^Undone: Mail from this sender/)).toBeVisible();
  await expect(row(mail, 'Saturday?')).toBeVisible();
  await mail.evaluate(() => window.demo.receive('Monday?', 'As you like.'));
  await mail.getByRole('tab', { name: /^Primary/ }).click();
  await expect(row(mail, 'Monday?')).toBeVisible();
});

test('standard folders have the names of the sidebar, whatever the server calls them', async ({ mail }) => {
  const chart = row(mail, 'Harbour chart, second proof');
  await chart.getByRole('checkbox').click();
  await mail.keyboard.press('v');
  const folders = mail.getByRole('listbox', { name: 'Folders' });
  await expect(folders.getByRole('option')).toHaveText(['Archive', 'Spam', 'Trash', ...tabs]);
  // Who knows the other name finds it as well.
  await mail.getByLabel('Find a folder').fill('deleted');
  await folders.getByRole('option', { name: 'Trash' }).click();
  await expect(mail.getByText('Conversation moved to Trash')).toBeVisible();
  await mail.getByRole('button', { name: 'Undo' }).click();
  // Where the user chooses what serves as what, it is about the names on the server.
  await open(mail, '?still#/settings/labels');
  const work = mail.getByRole('region', { name: 'Tidewater' });
  await expect(work.getByText('INBOX / Archive')).toBeAttached();
  await expect(work.getByText('Sent Items', { exact: true })).toBeAttached();
});

test('a label that is hidden can be had back at once, and later', async ({ mail }) => {
  const places = mail.getByRole('navigation', { name: 'Mailboxes' });
  const travel = places.getByRole('link', { name: 'Travel' });
  await travel.click({ button: 'right' });
  await mail.getByRole('menuitem', { name: 'Hide from the sidebar' }).click();
  await expect(travel).toHaveCount(0);
  await mail.getByRole('button', { name: 'Undo' }).click();
  await expect(travel).toBeVisible();
  await travel.click({ button: 'right' });
  await mail.getByRole('menuitem', { name: 'Hide from the sidebar' }).click();
  await expect(travel).toHaveCount(0);
  // It is in nobody's way, but whoever types its name means it.
  await row(mail, 'Three books are due on Friday').click({ button: 'right' });
  await mail.getByRole('menuitem', { name: 'Labels' }).click();
  const labels = mail.getByRole('listbox', { name: 'Labels' }).getByRole('option');
  await expect(labels.first()).toBeVisible();
  await expect(labels.filter({ hasText: 'Travel' })).toHaveCount(0);
  await mail.keyboard.type('trav');
  await expect(labels).toHaveText(['Travel not in the sidebar']);
  await mail.keyboard.press('Enter');
  await expect(labels.first()).toHaveAttribute('aria-checked', 'true');
  await mail.keyboard.press('Escape');
  // Its mail is where it was, and the settings know it.
  await mail.evaluate(() => { location.hash = '#/settings/labels'; });
  await mail.getByRole('switch', { name: 'Show Travel in the sidebar' }).click();
  await travel.click();
  await expect(row(mail, 'Three books are due on Friday')).toBeVisible();
});
