// Filters, labels and folders, contacts, security. What the page says is checked together with what the engine was told.
import type { Page } from '@playwright/test';
import type { Method } from '../src/lib/ipc/client';
import { expect, open, row, rpc, test } from './demo';

const calls = <T = Record<string, unknown>>(page: Page, method: Method) => page.evaluate((m) => window.demo.calls.filter((c) => c.method === m).map((c) => c.params), method) as Promise<T[]>;
const choose = (page: Page, ...paths: (string | null)[]) => page.evaluate((p) => window.demo.choose(...p), paths);
const button = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: typeof name === 'string' });
const dialog = (page: Page, name?: string | RegExp) => page.getByRole('dialog', { name }).last();
const item = (page: Page, name: string | RegExp) => page.getByRole('menuitem', { name });

test.describe('filters', () => {
  const names = (page: Page) => page.getByRole('list', { name: /Filters, in the order/ }).locator('.words b').allTextContents();

  test('says what it matches before it is saved, and can be applied to old mail and taken back', async ({ mail }) => {
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    // The first field is ready for typing.
    await mail.keyboard.type('dana');
    await expect(mail.getByText(/\d+ conversations? on this device match/)).toBeVisible();
    await expect(mail.getByRole('list', { name: 'Examples' }).getByRole('listitem').first()).toBeVisible();
    await mail.getByLabel('Star it').check();
    await button(mail, 'Create filter').click();
    await expect(mail.getByText('“From dana” is saved')).toBeVisible();
    expect(await names(mail)).toEqual(['Code review mail', 'From dana']);
    const [saved] = await calls(mail, 'rules.save');
    expect(saved).toMatchObject({ id: 0, query: 'from:dana', enabled: true, position: 1, actions: [{ type: 'star' }] });
    await button(mail, 'Apply to mail that is already here').click();
    await expect(mail.getByText(/Filter applied to \d+ conversations?/)).toBeVisible();
    await button(mail, 'Undo').click();
    await expect.poll(() => calls(mail, 'actions.undo')).toHaveLength(1);
  });

  test('asks for what is missing, next to the field', async ({ mail }) => {
    // In a small window the message is below what is seen when the first field has the focus.
    await mail.setViewportSize({ width: 760, height: 620 });
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    await button(mail, 'Create filter').click();
    const from = mail.getByRole('textbox', { name: 'From', exact: true });
    await expect(from).toBeFocused();
    await expect(from).toHaveAccessibleDescription('Fill in at least one of these fields. For all mail, enter in:anywhere as the words.');
    await expect(from).toBeInViewport({ ratio: 1 });
    await expect(mail.getByText('Fill in at least one of these fields.', { exact: false })).toBeInViewport({ ratio: 1 });
    expect(await calls(mail, 'rules.save')).toEqual([]);
  });

  test('can be put into another order with the keyboard and with the mouse', async ({ mail }) => {
    await open(mail, '?full&still#/settings/filters');
    const before = ['Code review mail', 'Boulder Barn', 'Contracts to the office', 'Old mailing list'];
    await expect.poll(() => names(mail)).toEqual(before);
    await button(mail, 'Move Code review mail, 1 of 4').press('ArrowDown');
    await expect.poll(() => names(mail)).toEqual(['Boulder Barn', 'Code review mail', 'Contracts to the office', 'Old mailing list']);
    // The handle keeps the focus, so it can go on.
    await expect(button(mail, 'Move Code review mail, 2 of 4')).toBeFocused();
    await mail.keyboard.press('Home');
    await expect.poll(() => names(mail)).toEqual(before);

    const handle = (await button(mail, 'Move Old mailing list, 4 of 4').boundingBox())!;
    const target = (await button(mail, 'Move Code review mail, 1 of 4').boundingBox())!;
    await mail.mouse.move(handle.x + 10, handle.y + 10);
    await mail.mouse.down();
    await mail.mouse.move(handle.x + 10, target.y - 5, { steps: 12 });
    await mail.mouse.up();
    await expect.poll(() => names(mail)).toEqual(['Old mailing list', ...before.slice(0, 3)]);
    expect((await calls<{ rule_ids: number[] }>(mail, 'rules.reorder')).at(-1)?.rule_ids).toEqual([4, 1, 2, 3]);
  });

  test('comes back to its old place when deleting it is undone', async ({ mail }) => {
    await open(mail, '?full&still#/settings/filters');
    await button(mail, 'More for Boulder Barn').click();
    await item(mail, 'Delete').click();
    await expect.poll(() => names(mail)).toEqual(['Code review mail', 'Contracts to the office', 'Old mailing list']);
    // The keyboard goes on at the filter that took its place.
    await expect(button(mail, 'More for Contracts to the office')).toBeFocused();
    await button(mail, 'Undo').click();
    await expect.poll(() => names(mail)).toEqual(['Code review mail', 'Boulder Barn', 'Contracts to the office', 'Old mailing list']);
    await expect(mail.getByText('Filter “Boulder Barn” is back')).toBeVisible();
  });

  test('undo from the keyboard means the deleted filter, not the mail that was archived before', async ({ mail }) => {
    await open(mail, '?full&still#/inbox');
    await expect(mail.getByRole('grid').getByRole('row').first()).toBeVisible();
    await mail.keyboard.press('j');
    await mail.keyboard.press('e');
    await expect(mail.getByText('Archived')).toBeVisible();
    await button(mail, 'Settings').click();
    await mail.getByRole('navigation', { name: 'Settings' }).getByRole('button', { name: 'Filters' }).click();
    await button(mail, 'More for Boulder Barn').click();
    await item(mail, 'Delete').click();
    await expect.poll(() => names(mail)).not.toContain('Boulder Barn');
    await mail.keyboard.press('Control+z');
    await expect.poll(() => names(mail)).toContain('Boulder Barn');
    expect(await calls(mail, 'actions.undo')).toEqual([]);
    // The keyboard is not left in the message when that goes away.
    await button(mail, 'New filter').focus();
    await button(mail, 'Dismiss').last().focus();
    await mail.keyboard.press('Enter');
    await expect(button(mail, 'New filter')).toBeFocused();
  });

  test('can be switched off, and stays on if that fails', async ({ mail }) => {
    await open(mail, '?full&still#/settings/filters');
    const on = mail.getByRole('switch', { name: 'Use Code review mail' });
    await expect(on).toBeChecked();
    await on.click();
    await expect(on).not.toBeChecked();
    await mail.evaluate(() => window.demo.fail('rules.save', { kind: 'network', message: 'The server does not answer.' }));
    await on.click();
    await expect(mail.getByText('The server does not answer.')).toBeVisible();
    await expect(on).not.toBeChecked();
  });

  test('says what there is to know about each one, also in its form', async ({ mail }) => {
    const about = (id: number) => mail.locator(`[data-rule="${id}"]`);
    await open(mail, '?full&still');
    const rules = await rpc(mail, 'rules.list', {});
    const note = 'The limit for today was reached, so 3 messages were not forwarded. It works while Postrider is running.';
    await mail.evaluate((all) => window.demo.answer('rules.list', all), rules.map((r) => (r.id === 1 ? { ...r, on_server: true, server_note: null } : r.id === 4 ? { ...r, server_note: 'A folder or label it uses no longer exists.' } : { ...r, server_note: note })));
    await mail.evaluate(() => { location.hash = '#/settings/filters'; });
    await expect(about(1)).toContainText('Runs on the server, even while Postrider is closed');
    await expect(about(2)).toContainText(note);
    // Also one that is switched off, because it may say why.
    await expect(about(4)).toContainText('Switched off');
    await expect(about(4)).toContainText('A folder or label it uses no longer exists.');
    await about(2).getByRole('button').click();
    await expect(mail.getByRole('heading', { name: 'Edit filter' })).toBeVisible();
    await expect(mail.getByText(note)).toBeVisible();
  });

  test('applying one to older mail goes on when the page is left, and then says what was left out', async ({ mail }) => {
    await open(mail, '?full&still#/settings/filters');
    await mail.evaluate(() => window.demo.hold('rules.run'));
    await button(mail, 'More for Boulder Barn').click();
    await item(mail, /^Apply to mail/).click();
    await expect(mail.locator('[data-rule="2"]')).toContainText('Being applied to mail that is already here…');
    await button(mail, 'Back to mail').click();
    await expect(mail.getByRole('row').first()).toBeVisible();
    await mail.evaluate(() => { location.hash = '#/settings/filters'; });
    await expect(mail.locator('[data-rule="2"]')).toContainText('Being applied');
    await button(mail, 'More for Code review mail').click();
    await expect(item(mail, /^Apply to mail/)).toBeDisabled();
    await mail.keyboard.press('Escape');
    const rules = await rpc(mail, 'rules.list', {});
    const note = 'When it was applied to older mail, 40 messages were left out, because their text is not on this device.';
    await mail.evaluate((all) => { window.demo.answer('rules.list', all); window.demo.release('rules.run'); }, rules.map((r) => (r.id === 2 ? { ...r, server_note: note } : r)));
    await expect(mail.getByText(/^Filter applied to \d+ conversations?/)).toBeVisible();
    await expect(mail.locator('[data-rule="2"]')).toContainText(note);
    await expect(mail.locator('[data-rule="2"]')).not.toContainText('Being applied');
  });

  test('is not offered for older mail if it only does something with new mail', async ({ mail }) => {
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    await mail.keyboard.type('dana');
    await mail.getByLabel('Do not notify me').check();
    await button(mail, 'Create filter').click();
    await expect(mail.locator('.words b').filter({ hasText: 'From dana' })).toBeVisible();
    await expect(button(mail, 'Apply to mail that is already here')).toHaveCount(0);
    await button(mail, 'More for From dana').click();
    await expect(item(mail, /^Apply to mail/)).toBeDisabled();
    await expect(item(mail, /^Apply to mail/)).toContainText('What it does only makes sense for new mail');
  });

  test('one whose folder is gone can be switched off, and is repaired with another folder', async ({ mail }) => {
    await open(mail, '?full&still#/settings/labels');
    await button(mail, 'More for Code').click();
    await item(mail, 'Delete').click();
    await dialog(mail).locator('.danger').click();
    await expect(button(mail, 'More for Code')).toHaveCount(0);
    await mail.evaluate(() => { location.hash = '#/settings/filters'; });
    const rule = mail.locator('[data-rule="1"]');
    await expect(rule).toContainText('A folder or label it uses no longer exists.');
    const on = mail.getByRole('switch', { name: 'Use Code review mail' });
    await on.click();
    await expect(on).not.toBeChecked();
    await expect(rule).toContainText('Switched off');
    // Not on again without a label, in the engine's words.
    await on.click();
    await expect(mail.getByText('The folder or label of this filter no longer exists. Choose another one.')).toBeVisible();
    await expect(on).not.toBeChecked();

    await rule.getByRole('button').click();
    await button(mail, 'Save').click();
    await expect(mail.getByRole('alert')).toHaveText('Remove the label that no longer exists.');
    await button(mail, 'Remove').click();
    await expect(mail.getByRole('alert')).toHaveText('Choose at least one thing to do.');
    await mail.getByLabel('Skip the filters below for it').check();
    await expect(mail.getByRole('alert')).toHaveText('Skipping the filters below is not enough on its own. Choose something else to do as well.');
    await mail.getByLabel('Star it').check();
    await button(mail, 'Save').click();
    await expect(rule).not.toContainText('no longer exists');
  });

  test('looking for examples is no search of the user', async ({ mail }) => {
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    await mail.keyboard.type('dana');
    await expect(mail.getByRole('list', { name: 'Examples' })).toBeVisible();
    const looks = (await calls<{ limit: number; preview: boolean }>(mail, 'threads.list')).filter((c) => c.limit === 3);
    expect(looks.length).toBeGreaterThan(0);
    expect(looks.every((c) => c.preview)).toBe(true);
  });

  test('does not forward mail without a second look', async ({ mail }) => {
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    await mail.keyboard.type('dana');
    await mail.getByLabel('Forward it').check();
    await expect(mail.getByText('People who break into an account set up such filters', { exact: false })).toBeVisible();
    await mail.getByLabel('Forward to').fill('nobody');
    await button(mail, 'Create filter').click();
    await expect(mail.getByRole('alert').filter({ hasText: 'nobody' })).toBeVisible();
    await mail.getByLabel('Forward to').fill('office@tidewater.example');
    await button(mail, 'Create filter').click();
    await expect(dialog(mail, 'Forward mail to office@tidewater.example?')).toBeVisible();
    await dialog(mail).getByRole('button', { name: 'Cancel' }).click();
    expect(await calls(mail, 'rules.save')).toEqual([]);
    await button(mail, 'Create filter').click();
    await dialog(mail).getByRole('button', { name: 'Forward it' }).click();
    await expect(mail.getByText('Sends a copy to office@tidewater.example', { exact: false })).toBeVisible();
  });

  test('starts from a message, and input is not lost by a click elsewhere', async ({ mail }) => {
    await row(mail, 'Saturday?').click();
    await expect(mail.getByRole('heading', { name: 'Saturday?' })).toBeVisible();
    await mail.locator('article').last().getByRole('button', { name: /^More/ }).click();
    await item(mail, 'Filter mail like this').click();
    const from = mail.getByRole('textbox', { name: 'From', exact: true });
    await expect(from).toHaveValue(/@/);
    await mail.getByLabel('Mark it as read').check();

    await button(mail, 'Contacts').click();
    await expect(dialog(mail, 'Discard your changes?')).toBeVisible();
    await button(mail, 'Keep editing').click();
    await expect(from).toHaveValue(/@/);
    await expect(mail.getByRole('heading', { name: 'Filters', level: 1 })).toBeVisible();
    await button(mail, 'Contacts').click();
    await button(mail, 'Discard').click();
    await expect(mail.getByRole('heading', { name: 'Contacts', level: 1 })).toBeVisible();
  });

  test('can be written as a search', async ({ mail }) => {
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    await button(mail, 'Show as a search').click();
    await mail.getByRole('textbox', { name: 'Search', exact: true }).fill('from:(dana OR luca) has:attachment filename:pdf -subject:draft');
    await expect(mail.getByRole('textbox', { name: 'From', exact: true })).toHaveValue('dana OR luca');
    await expect(mail.getByLabel('Has an attachment')).toBeChecked();
    await expect(mail.getByLabel('Has the words')).toHaveValue(/filename:pdf/);
  });
});

test.describe('labels and folders', () => {
  const box = (page: Page, name: string) => page.getByRole('table').getByRole('row').filter({ has: page.getByRole('rowheader').getByRole('button', { name: new RegExp(`^${name}`) }) });

  test('makes a label, renames it, and says what deleting it does to the mail', async ({ mail }) => {
    await open(mail, '?still#/settings/labels');
    await mail.getByRole('region', { name: 'Personal' }).getByRole('button', { name: 'New label' }).click();
    await mail.keyboard.type('Family');
    await expect(dialog(mail).getByRole('alert')).toHaveText('There is a label with this name there already.');
    await dialog(mail).getByLabel('Name').fill('Garden');
    await button(mail, 'Create').click();
    await expect(box(mail, 'Garden')).toBeVisible();

    await box(mail, 'Garden').getByRole('button', { name: /^Garden/ }).click();
    await dialog(mail).getByLabel('Name').fill('Allotment');
    await mail.keyboard.press('Enter');
    await expect(box(mail, 'Allotment')).toBeVisible();
    await expect(box(mail, 'Garden')).toHaveCount(0);
    // The one who opened the window gets the focus back.
    await expect(box(mail, 'Allotment').getByRole('button', { name: /^Allotment/ })).toBeFocused();

    await button(mail, 'More for Travel').click();
    await item(mail, 'Delete').click();
    await expect(dialog(mail)).toContainText(/keep|stay|only the label/i);
    await dialog(mail).getByRole('button', { name: 'Cancel' }).click();
    expect(await calls(mail, 'mailboxes.delete')).toEqual([]);
    await expect(button(mail, 'More for Travel')).toBeFocused();
    await mail.keyboard.press('Enter');
    await item(mail, 'Delete').click();
    await dialog(mail).locator('.danger').click();
    await expect(box(mail, 'Travel')).toHaveCount(0);
    await expect(mail.locator(':focus')).toHaveAttribute('aria-label', /^More for /);
  });

  test('hides a label from the sidebar, and puts a folder into another one', async ({ mail }) => {
    await open(mail, '?full&still#/settings/labels');
    await mail.getByRole('switch', { name: 'Show Money in the sidebar' }).click();
    await expect(mail.getByRole('switch', { name: 'Show Money in the sidebar' })).not.toBeChecked();
    expect((await calls(mail, 'mailboxes.update')).at(-1)).toMatchObject({ hidden: true });

    await box(mail, 'River survey').getByRole('button', { name: /^River survey/ }).click();
    await dialog(mail).getByLabel('Inside').selectOption({ label: 'Projects / Harbour atlas' });
    await button(mail, 'Save').click();
    await expect(box(mail, 'River survey')).toContainText('in Projects / Harbour atlas');
    // A folder cannot go into itself or into what is inside of it.
    await box(mail, 'Projects').getByRole('button', { name: /^Projects/ }).click();
    await expect(dialog(mail).getByLabel('Inside').locator('option')).toHaveText(['Nothing, at the top', 'Newsletters 2019 to 2023', 'Shared', 'Shared / Reading room bookings']);
  });

  test('does not offer what the server does not allow', async ({ mail }) => {
    await open(mail, '?full&still#/settings/labels');
    await button(mail, 'More for Reading room bookings').click();
    await expect(item(mail, /Delete/)).toBeDisabled();
    await expect(item(mail, /Delete/)).toContainText('The server does not allow it');
    await item(mail, 'Edit').click();
    // To be read and copied, but not changed.
    await expect(dialog(mail).getByLabel('Name')).not.toBeEditable();
    await expect(dialog(mail)).toContainText('The server does not allow another name.');
    await expect(dialog(mail).getByLabel('Inside')).toHaveCount(0);
  });

  test('does not say that a folder is empty if nobody has counted', async ({ mail }) => {
    await open(mail, '?full&still#/settings/labels');
    await expect(box(mail, 'River survey').getByTitle('Not counted, because it is not kept on this device')).toBeVisible();
    await button(mail, 'More for River survey').click();
    await item(mail, 'Delete').click();
    await expect(dialog(mail)).toContainText('How much that is, only the server knows');
    await expect(dialog(mail)).not.toContainText('no mail');
    await mail.keyboard.press('Escape');
    // Trash can be emptied although its number is not known.
    const trash = (await rpc(mail, 'mailboxes.list', {})).find((m) => m.role === 'trash' && m.account_id === 2)!;
    await rpc(mail, 'mailboxes.update', { mailbox_id: trash.id, name: null, color: null, hidden: null, synced: false, role: null, parent_id: null });
    const place = mail.getByRole('region', { name: 'Tidewater' }).locator('.place').filter({ hasText: 'Trash' });
    await expect(place).toContainText('Not counted');
    await place.getByRole('button', { name: 'More for Trash' }).click();
    await expect(item(mail, 'Empty')).toBeEnabled();
  });

  test('shows that something is being deleted, for as long as that takes, and leaves everything else alone', async ({ mail }) => {
    await open(mail, '?still#/settings/labels');
    await mail.evaluate(() => window.demo.hold('mailboxes.delete'));
    await button(mail, 'More for Travel').click();
    await item(mail, 'Delete').click();
    await dialog(mail).locator('.danger').click();
    await expect(box(mail, 'Travel')).toContainText('Being deleted');
    await expect(box(mail, 'Travel').getByRole('switch').first()).toBeDisabled();
    await expect(mail.getByRole('navigation', { name: 'Mailboxes' }).getByRole('link', { name: /^Deleting Travel…/ })).toBeVisible();
    await button(mail, 'More for Travel, being deleted').click();
    await expect(item(mail, /^Delete/)).toBeDisabled();
    await expect(item(mail, /^Delete/)).toContainText('It is being deleted');
    await expect(item(mail, 'Show its mail')).toBeEnabled();
    await mail.keyboard.press('Escape');

    // The rest goes on, on this page and on the others.
    await button(mail, 'Edit Money').or(box(mail, 'Money').getByRole('button', { name: /^Money/ })).first().click();
    await dialog(mail).getByLabel('Name').fill('Bills');
    await mail.keyboard.press('Enter');
    await expect(box(mail, 'Bills')).toBeVisible();
    await expect(box(mail, 'Travel')).toContainText('Being deleted');
    await mail.evaluate(() => { location.hash = '#/inbox'; });
    await expect(mail.getByRole('row').first()).toBeVisible();
    await mail.evaluate(() => { location.hash = '#/settings/labels'; });
    await expect(box(mail, 'Travel')).toContainText('Being deleted');
    await mail.evaluate(() => window.demo.release('mailboxes.delete'));
    await expect(box(mail, 'Travel')).toHaveCount(0);
    await expect(mail.getByRole('navigation', { name: 'Mailboxes' }).getByText('Travel')).toHaveCount(0);
  });

  test('exports mail into a folder that was chosen', async ({ mail }) => {
    await open(mail, '?still#/settings/labels');
    await choose(mail, null, '/home/robin/Backup');
    await button(mail, 'More for Travel').click();
    await item(mail, /Export/).click();
    expect(await calls(mail, 'mailboxes.export')).toEqual([]);
    await button(mail, 'More for Travel').click();
    await item(mail, /Export/).click();
    await expect(mail.getByText(/Travel\.mbox|\/home\/robin\/Backup|exported|saved/i).first()).toBeVisible();
    expect(await calls(mail, 'mailboxes.export')).toMatchObject([{ path: '/home/robin/Backup' }]);
  });

  test('another folder can become the archive', async ({ mail }) => {
    await open(mail, '?full&still#/settings/labels');
    const archive = mail.getByRole('region', { name: 'Tidewater' }).getByLabel('Archive', { exact: true });
    await archive.selectOption({ label: 'Newsletters 2019 to 2023' });
    await expect.poll(() => calls(mail, 'mailboxes.update')).toMatchObject([{ role: 'archive' }]);
    await expect(archive.locator('option:checked')).toHaveText('Newsletters 2019 to 2023');
  });
});

test.describe('contacts', () => {
  const people = (page: Page) => page.getByRole('grid', { name: 'Contacts' }).getByRole('row');
  const find = (page: Page) => page.getByRole('searchbox', { name: 'Find a contact' });

  test('stays quick with ten thousand of them, and reaches the last one', async ({ mail }) => {
    await open(mail, '?full&still#/settings/contacts');
    const grid = mail.getByRole('grid', { name: 'Contacts' });
    await expect(people(mail).first()).toBeVisible();
    await expect(mail.getByText(/^10,0\d\d people$/)).toBeVisible();
    // Only what can be seen exists.
    expect(await people(mail).count()).toBeLessThan(60);
    await find(mail).press('ArrowDown');
    // What is on the way there is not fetched. Until the answer, there are places for the people.
    await mail.evaluate(() => window.demo.hold('contacts.list'));
    await mail.keyboard.press('End');
    await expect(grid.locator('[aria-busy=true]').first()).toBeVisible();
    await mail.evaluate(() => window.demo.release('contacts.list'));
    await expect(grid.locator('[aria-busy=true]')).toHaveCount(0);
    await expect(grid).toHaveAttribute('aria-activedescendant', /contact-/);
    const total = Number(await grid.getAttribute('aria-rowcount'));
    await expect(people(mail).last()).toHaveAttribute('aria-rowindex', String(total));
    await expect(people(mail).last()).toBeInViewport({ ratio: 1 });
    expect(await calls(mail, 'contacts.list')).toHaveLength(2);
    expect(await people(mail).count()).toBeLessThan(60);
    // In a small window, where the tools need two lines, too.
    await mail.setViewportSize({ width: 760, height: 620 });
    await mail.keyboard.press('ArrowUp');
    await mail.keyboard.press('ArrowDown');
    await expect(people(mail).last()).toBeInViewport({ ratio: 1 });
    await expect(find(mail)).toBeInViewport({ ratio: 1 });
    await mail.keyboard.press('Home');
    await expect(people(mail).first()).toHaveAttribute('aria-rowindex', '1');
    await find(mail).fill('whitlock');
    await expect(people(mail)).toHaveCount(1);
    await expect(people(mail)).toContainText('dana.whitlock@oldharbour.example');
  });

  test('shows those who are saved, and those who are blocked, wherever they are in the list', async ({ mail }) => {
    await open(mail, '?full&still#/settings/contacts');
    await expect(mail.getByText(/^10,0\d\d people$/)).toBeVisible();
    await find(mail).press('ArrowDown');
    await mail.keyboard.press('End');
    await mail.getByRole('radio', { name: 'Blocked' }).check({ force: true });
    await expect(mail.getByText('You have not blocked any of your contacts.').or(people(mail).first())).toBeVisible();
    await rpc(mail, 'senders.block', { sender: 'dana.whitlock@oldharbour.example', blocked: true });
    await expect(people(mail).filter({ hasText: 'Dana Whitlock' })).toContainText('Blocked');
    await mail.getByRole('radio', { name: 'Saved' }).check({ force: true });
    await expect(mail.getByText(/^4,0\d\d people$/)).toBeVisible();
    // From the beginning, although it was at the end before.
    await expect(people(mail).first()).toHaveAttribute('aria-rowindex', '1');
    expect((await calls<{ kind: string; offset: number }>(mail, 'contacts.list')).at(-1)).toMatchObject({ kind: 'saved', offset: 0 });
  });

  test('are written to a file for other programs, or as a table', async ({ mail }) => {
    await open(mail, '?still#/settings/contacts');
    await button(mail, 'Export').click();
    await choose(mail, null, '/home/robin/people.csv');
    await item(mail, 'vCard, for phones and other mail programs').click();
    await expect(button(mail, 'Export')).toBeFocused();
    expect(await calls(mail, 'contacts.export')).toEqual([]);
    // Everybody is in the file, also those that a search has just hidden.
    await find(mail).fill('whitlock');
    await expect(people(mail)).toHaveCount(1);
    await button(mail, 'Export').click();
    await expect(mail.getByRole('menu', { name: 'Export all contacts' })).toBeVisible();
    await item(mail, 'Table, for spreadsheets').click();
    await expect(mail.getByText('Your contacts are in people.csv')).toBeVisible();
    await find(mail).fill('');
    await mail.getByRole('radio', { name: 'Blocked' }).check({ force: true });
    await expect(mail.getByText('You have not blocked any of your contacts.')).toBeVisible();
    await expect(button(mail, 'Export')).toBeDisabled();
    expect(await calls(mail, 'contacts.export')).toEqual([{ kind: 'all', path: '/home/robin/people.csv' }]);
  });

  test('adds someone, but nobody twice', async ({ mail }) => {
    await open(mail, '?still#/settings/contacts');
    await find(mail).fill('noor@haddad.example');
    await button(mail, 'Add as a new contact').click();
    await expect(dialog(mail).getByLabel('Address')).toHaveValue('noor@haddad.example');
    await dialog(mail).getByLabel('Name').fill('Noor Haddad');
    await dialog(mail).getByLabel('Address').fill('noor');
    await button(mail, 'Save').click();
    await expect(dialog(mail).getByRole('alert')).toHaveText('This is not a mail address.');
    await expect(dialog(mail).getByLabel('Address')).toBeFocused();
    await dialog(mail).getByLabel('Address').fill('dana.whitlock@oldharbour.example');
    await button(mail, 'Save').click();
    await expect(dialog(mail).getByRole('alert')).toHaveText('Dana Whitlock has this address already.');
    await dialog(mail).getByLabel('Address').fill('noor@haddad.example');
    await button(mail, 'Save').click();
    await expect(dialog(mail)).toHaveCount(0);
    await expect(people(mail).filter({ hasText: 'Noor Haddad' })).toBeVisible();
  });

  test('can be used with the keyboard alone, and deleting can be taken back', async ({ mail }) => {
    await open(mail, '?still#/settings/contacts');
    await find(mail).fill('dana');
    await expect(people(mail)).toHaveCount(1);
    await mail.keyboard.press('ArrowDown');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail, 'Dana Whitlock')).toBeVisible();
    await dialog(mail).getByLabel('Name').fill('Dana W.');
    await mail.keyboard.press('Enter');
    await expect(people(mail)).toContainText('Dana W.');
    await expect(mail.getByRole('grid', { name: 'Contacts' })).toBeFocused();
    await mail.keyboard.press('Delete');
    await expect(mail.getByText('Nobody here matches “dana”.')).toBeVisible();
    await button(mail, 'Undo').click();
    await expect(people(mail)).toContainText('Dana W.');
  });

  test('blocks, shows pictures, writes, and shows their mail', async ({ mail }) => {
    await open(mail, '?still#/settings/contacts');
    await find(mail).fill('luca');
    await button(mail, 'More for Luca Moretti').click();
    await item(mail, 'Always show pictures').or(mail.getByRole('menuitemcheckbox', { name: 'Always show pictures' })).click();
    await expect(people(mail)).toContainText('Pictures');
    await button(mail, 'More for Luca Moretti').click();
    await item(mail, 'Block').or(mail.getByRole('menuitemcheckbox', { name: 'Block' })).click();
    await expect(people(mail)).toContainText('Blocked');
    expect(await calls(mail, 'senders.block')).toEqual([{ sender: 'luca.moretti@portolano.example', blocked: true }]);
    await button(mail, 'Undo').click();
    await expect(people(mail)).not.toContainText('Blocked');
    await button(mail, 'More for Luca Moretti').click();
    await item(mail, 'Show mail').click();
    await expect(mail).toHaveURL(/search/);
    await expect(mail.getByRole('row').first()).toBeVisible();
  });

  test('imports vCard files', async ({ mail }) => {
    await open(mail, '?still#/settings/contacts');
    await choose(mail, '/home/robin/people.vcf');
    await button(mail, 'Import').click();
    await expect(mail.getByText('2 contacts added, 1 skipped')).toBeVisible();
    await expect(people(mail).filter({ hasText: 'Emil Sørensen' })).toBeVisible();
  });
});

test.describe('security', () => {
  const section = (page: Page, name: string) => page.getByRole('region', { name });

  test('a passphrase is set, changed and removed', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await expect(mail.getByLabel('Lock automatically')).toBeDisabled();
    await button(mail, 'Set a passphrase').click();
    await mail.keyboard.type('too short');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toContainText('at least 10 characters');
    await mail.getByLabel('New passphrase').fill('correct horse battery');
    await mail.getByLabel('The same again').fill('correct horse batterx');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toHaveText('The two are not the same.');
    await mail.getByLabel('The same again').fill('correct horse battery');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Your mail is protected by the passphrase now')).toBeVisible();
    await expect(dialog(mail)).toHaveCount(0);

    // Now it can lock itself, and there is a choice about what goes on meanwhile.
    await mail.getByLabel('Lock automatically').selectOption({ label: 'After 15 minutes' });
    await mail.getByRole('radio', { name: 'Go on working in the background' }).focus();
    await mail.keyboard.press('ArrowDown');
    await expect(mail.getByRole('radio', { name: 'Stop and close everything' })).toBeChecked();
    expect((await calls(mail, 'settings.set')).at(-1)).toMatchObject({ auto_lock_minutes: 15, while_locked: 'disconnect' });

    await section(mail, 'Passphrase and locking').getByRole('button', { name: 'Change' }).click();
    await mail.keyboard.type('wrong one');
    await mail.keyboard.press('Enter');
    await expect(mail.getByLabel('New passphrase')).toBeFocused();
    await mail.keyboard.type('four random words here');
    await mail.getByLabel('The same again').fill('four random words here');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toHaveText('That is not the passphrase. Try again.');
    await expect(mail.getByLabel('Present passphrase')).toBeFocused();
    await mail.getByLabel('Present passphrase').fill('correct horse battery');
    await button(mail, 'Change passphrase').click();
    await expect(mail.getByText('The passphrase is changed')).toBeVisible();

    await section(mail, 'Passphrase and locking').getByRole('button', { name: 'Remove' }).click();
    await mail.keyboard.type('four random words here');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('The passphrase is removed')).toBeVisible();
    await expect(button(mail, 'Set a passphrase')).toBeFocused();
  });

  test('locking leaves nothing on the screen', async ({ mail }) => {
    await open(mail, '?still&store=locked#/settings/security');
    await mail.getByLabel('Passphrase').fill('demo');
    await mail.keyboard.press('Enter');
    await button(mail, 'Lock now').click();
    await expect(mail.getByRole('heading', { name: 'Your mail is locked' })).toBeVisible();
    await expect(mail.locator('.settings')).toHaveCount(0);
  });

  test('pictures from the web follow the choice, or keep the old one if it cannot be saved', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await mail.getByRole('radio', { name: 'Show them from people I know' }).check();
    expect((await calls(mail, 'settings.set')).at(-1)).toMatchObject({ load_remote_images: 'contacts' });
    await mail.evaluate(() => window.demo.fail('settings.set', { kind: 'storage', message: 'The disk is full.' }));
    await mail.getByText('Show them always').click();
    await expect(mail.getByText('The disk is full.')).toBeVisible();
    await expect(mail.getByRole('radio', { name: 'Show them from people I know' })).toBeChecked();
  });

  test('decisions about senders are taken back, and made for a whole domain', async ({ mail }) => {
    await open(mail, '?full&still#/settings/security');
    const senders = mail.getByRole('list', { name: 'Senders' }).getByRole('listitem');
    await expect(senders).toHaveCount(4);
    await button(mail, 'Unblock news@boulderbarn.example').click();
    await expect(senders).toHaveCount(3);
    // The keyboard goes on where it was.
    await expect(button(mail, 'Stop showing pictures from hello@fernandfield.example')).toBeFocused();
    await button(mail, 'Undo').click();
    await expect(senders).toHaveCount(4);
    await button(mail, 'Add a sender').click();
    await mail.keyboard.type('not a domain');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toBeVisible();
    await dialog(mail).getByLabel('Address or domain').fill('Lottery.example');
    await expect(dialog(mail)).toContainText('Everyone whose address ends with @lottery.example.');
    await button(mail, 'Add').click();
    await expect(senders.filter({ hasText: 'Everyone at lottery.example' })).toContainText('Blocked');
    expect((await calls(mail, 'senders.block')).at(-1)).toEqual({ sender: '@lottery.example', blocked: true });
  });

  test('a key is imported, with a password only if it has one', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await button(mail, 'Import a key').click();
    await button(mail, 'Import').click();
    await expect(dialog(mail).getByRole('alert')).toHaveText('Paste a key, or choose a file.');
    await choose(mail, '/home/robin/old key.p12');
    await button(mail, 'Choose a file').click();
    await expect(dialog(mail)).toContainText('old key.p12');
    await expect(mail.getByLabel('Password of the key')).toHaveCount(0);
    await button(mail, 'Import').click();
    await expect(mail.getByLabel('Password of the key')).toBeFocused();
    await expect(dialog(mail).getByRole('alert')).toHaveCount(0);
    await mail.keyboard.type('wrong');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toHaveText('That is not the password. Try again.');
    await mail.getByLabel('Password of the key').fill('demo');
    await mail.keyboard.press('Enter');
    // What was imported is shown at once, because only the user can say whose it is.
    await expect(dialog(mail, 'Priya Raman')).toContainText('with the private part');
    await mail.keyboard.press('Escape');
    await expect(mail.getByRole('list', { name: 'Your keys' })).toContainText('Priya Raman');
  });

  test('a key counts as verified only after its whole fingerprint was compared', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    const kofi = mail.getByRole('list', { name: 'Keys of others' }).getByRole('button', { name: /Kofi Mensah/ });
    await expect(kofi).toContainText('Not verified');
    await kofi.click();
    const given = mail.getByLabel('Or paste a fingerprint that you got in a safe way');
    const yes = button(mail, 'It is the same');
    await given.fill('C813 E45D');
    await expect(dialog(mail)).toContainText('This is only a part.');
    await expect(yes).toBeDisabled();
    await given.fill('B2D4 77E0 1C6A 5F98 3E02 41CD 90AB 6F27 C813 E45E');
    await expect(dialog(mail).getByRole('alert')).toContainText('This is a different fingerprint.');
    await expect(yes).toBeDisabled();
    await given.fill('b2d477e01c6a5f983e0241cd90ab6f27c813e45d');
    await expect(dialog(mail)).toContainText('It is the same.');
    await yes.click();
    await expect(dialog(mail)).toContainText('You have compared the fingerprint.');
    await button(mail, 'Close').click();
    await expect(kofi).toContainText('Verified');
    await expect(kofi).toBeFocused();
    await kofi.click();
    await button(mail, 'Take back').click();
    await button(mail, 'It is different').click();
    await expect(dialog(mail)).toContainText('You have rejected this key.');
    expect((await calls<{ trust: string }>(mail, 'keys.set_trust')).map((c) => c.trust)).toEqual(['verified', 'unverified', 'rejected']);
  });

  test('two keys for one address are pointed out', async ({ mail }) => {
    await open(mail, '?full&still#/settings/security');
    const kofi = mail.getByRole('list', { name: 'Keys of others' }).getByRole('button', { name: /Kofi Mensah/ });
    await expect(kofi.first()).toContainText('Not used, another key comes first');
    await expect(kofi.last()).toContainText('There is another key for this address');
    // This one came later, and nobody has said that it is the right one.
    await kofi.first().click();
    await expect(dialog(mail)).toContainText('There is another key for this address.');
    await expect(dialog(mail)).toContainText('Mail is encrypted with the other one, not with this one.');
    const print = await dialog(mail).locator('code').textContent();
    // Whoever has compared it decides.
    await button(mail, 'It is the same').click();
    await expect(dialog(mail)).toContainText('Mail is encrypted with this one.');
    await expect(dialog(mail)).not.toContainText('Compare the fingerprints');
    await button(mail, 'Show the other one').click();
    await expect(dialog(mail).locator('code')).not.toHaveText(print!);
    await expect(dialog(mail)).toContainText('Mail is encrypted with the other one, not with this one.');
  });

  test('a key is made, and its backup needs a passphrase and a place', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await button(mail, 'Create a key').click();
    await button(mail, 'Create').click();
    await expect(mail.getByText('The key for robin@okafor.example is ready.', { exact: false })).toBeVisible();
    await mail.getByRole('note').getByRole('button', { name: 'Save a backup' }).click();
    await choose(mail, null, '/media/stick/robin.asc');
    await mail.getByLabel('New passphrase').fill('correct horse battery');
    await mail.getByLabel('The same again').fill('correct horse battery');
    // Closing the file dialog is not an error, and nothing has to be typed again.
    await button(mail, 'Choose where to save').click();
    expect(await calls(mail, 'keys.export')).toEqual([]);
    await button(mail, 'Choose where to save').click();
    await expect(mail.getByText('Backup saved as robin.asc')).toBeVisible();
    await expect(mail.getByText('The key for robin@okafor.example is ready.', { exact: false })).toHaveCount(0);
    expect(await calls(mail, 'keys.export')).toMatchObject([{ private: true, path: '/media/stick/robin.asc' }]);
  });

  test('an own key can be extended, and revoked for good', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    const mine = mail.getByRole('list', { name: 'Your keys' }).getByRole('button').first();
    await mine.click();
    await dialog(mail).getByRole('button', { name: 'Change' }).click();
    const ask = dialog(mail, 'How long is this key good?');
    await expect(ask).toContainText('So far it has no end.');
    await expect(ask.getByRole('button', { name: 'Save' })).toBeDisabled();
    await ask.getByLabel('From today on').selectOption({ label: 'For a year' });
    await ask.getByRole('button', { name: 'Save' }).click();
    const year = new Date(Date.now() + 365 * 86_400_000).getFullYear();
    const about = dialog(mail, 'Robin Okafor');
    await expect(about.locator('dl')).toContainText(new RegExp(`Valid until\\s*\\d+ \\S+ ${year}`));
    // It opens on the way back, and says what has changed.
    await about.getByRole('button', { name: 'Change' }).click();
    await expect(ask).toContainText(`So far it is good until`);
    await ask.getByLabel('From today on').selectOption({ label: 'Without end' });
    await ask.getByRole('button', { name: 'Save' }).click();
    await expect(about.locator('dl')).toContainText('No end');
    expect((await calls<{ expires: number | null }>(mail, 'keys.set_expiry')).map((c) => c.expires === null)).toEqual([false, true]);

    await about.getByRole('button', { name: 'Revoke' }).click();
    const revoke = dialog(mail, 'Revoke this key?');
    await expect(revoke).toContainText('Mail from robin.okafor@tidewater.example is no longer signed');
    await expect(revoke).toContainText('not even older mail');
    await revoke.getByLabel('Why').selectOption({ label: 'I use another key instead' });
    await expect(revoke).toContainText('What you have signed so far remains valid.');
    await mail.evaluate(() => window.demo.fail('keys.revoke', { kind: 'storage', message: 'The disk is full' }));
    await revoke.getByRole('button', { name: 'Revoke for good' }).click();
    await expect(revoke).toContainText('The disk is full');
    await revoke.getByRole('button', { name: 'Revoke for good' }).click();
    // Nobody knows it yet, so it has to be sent to those who have the key.
    await expect(about.getByRole('alert')).toContainText('send them the public key once more');
    await expect(about.getByRole('button', { name: 'Revoke' })).toHaveCount(0);
    await expect(about.getByRole('button', { name: 'Change' })).toHaveCount(0);
    await choose(mail, null, '/home/robin/robin.asc');
    await about.getByRole('button', { name: 'Save public key' }).click();
    await about.getByRole('button', { name: 'Save public key' }).click();
    await expect.poll(() => calls(mail, 'keys.export')).toMatchObject([{ private: false, path: '/home/robin/robin.asc' }]);
    await mail.keyboard.press('Escape');
    await expect(mine).toContainText('Revoked');
    expect((await calls(mail, 'keys.revoke')).at(-1)).toMatchObject({ reason: 'replaced' });
    // The address can get a new one.
    await button(mail, 'Create a key').click();
    await expect(dialog(mail).getByLabel('For').locator('option')).toContainText(['robin@okafor.example', 'robin.okafor@tidewater.example']);
  });

  test('a certificate counts because of who issued it, and that cannot be changed here', async ({ mail }) => {
    await open(mail, '?full&still#/settings/security');
    const others = mail.getByRole('list', { name: 'Keys of others' });
    await others.getByRole('button', { name: /Hanna Weiss/ }).click();
    await expect(dialog(mail)).toContainText('“Example Mail CA 2” has checked whose certificate this is.');
    // Nobody has compared anything, and there is nothing to take back.
    await expect(dialog(mail)).not.toContainText('You have compared');
    await expect(button(mail, 'Take back')).toHaveCount(0);
    await expect(button(mail, 'Revoke')).toHaveCount(0);
    await button(mail, 'Do not use it').click();
    await expect(dialog(mail)).toContainText('You have rejected this key.');
    await button(mail, 'Allow it again').click();
    await expect(dialog(mail)).toContainText('has checked whose certificate this is.');
    await mail.keyboard.press('Escape');

    await others.getByRole('button', { name: /y\.tanaka/ }).click();
    await expect(dialog(mail)).toContainText('“Portolano Internal CA” says so, but that is not one of the authorities that mail programs trust.');
    await mail.keyboard.press('Escape');

    // One's own ends in a few weeks, and only the authority can do something about that.
    await mail.getByRole('list', { name: 'Your keys' }).getByRole('button', { name: /S\/MIME/ }).click();
    await expect(dialog(mail)).toContainText('Ask Example Mail CA 2 for a new certificate in time');
    await expect(dialog(mail).getByRole('button', { name: /^(Change|Extend|Revoke)$/ })).toHaveCount(0);
  });

  test('what an import left out is said', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await button(mail, 'Import a key').click();
    await choose(mail, '/home/robin/old keyring.asc');
    await button(mail, 'Choose a file').click();
    await button(mail, 'Import').click();
    await expect(dialog(mail, 'Priya Raman')).toContainText('2 other keys in it are damaged, or of a kind that Postrider cannot use.');
    await mail.keyboard.press('Escape');
    await mail.evaluate(() => window.demo.answer('keys.import', { keys: [], skipped: 1 }));
    await button(mail, 'Import a key').click();
    await mail.getByLabel('Key as text').fill('-----BEGIN PGP PUBLIC KEY BLOCK-----');
    await button(mail, 'Import').click();
    await expect(dialog(mail).getByRole('alert')).toContainText('There is a key in it, but it is damaged');
  });

  test('deleting an own key says what is lost', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await mail.getByRole('list', { name: 'Your keys' }).getByRole('button').first().click();
    await button(mail, 'Delete').click();
    await expect(dialog(mail, 'Delete your key?')).toContainText('can never be read again, unless you have a backup');
    await expect(dialog(mail, 'Delete your key?')).toContainText('robin.okafor@tidewater.example is no longer signed');
    // Enter must not be enough for this.
    await mail.keyboard.press('Enter');
    expect(await calls(mail, 'keys.delete')).toEqual([]);
  });

  test('a proxy is tried before it is used, and nobody has to wait while the accounts connect again', async ({ mail }) => {
    const proxy = section(mail, 'Proxy');
    await open(mail, '?still#/settings/security');
    await button(mail, 'Set up').click();
    await dialog(mail).getByLabel('Server').fill('socks5://robin:wrong@proxy.example:1080');
    await mail.keyboard.press('Tab');
    await expect(dialog(mail).getByLabel('Server')).toHaveValue('proxy.example');
    await expect(dialog(mail).getByLabel('User name')).toHaveValue('robin');
    await dialog(mail).getByLabel('Port').fill('99999');
    await button(mail, 'Check and save').click();
    await expect(dialog(mail).getByRole('alert')).toHaveText('A number from 1 to 65535.');
    expect(await calls(mail, 'settings.try_proxy')).toEqual([]);
    await dialog(mail).getByLabel('Port').fill('1080');
    await button(mail, 'Check and save').click();
    await expect(dialog(mail).getByText('Connecting to a mail server through it.')).toBeVisible();
    await expect(dialog(mail)).toContainText('The proxy did not accept the user name or password');
    // Nothing has changed so far: with this one no mail would arrive.
    expect(await calls(mail, 'settings.set')).toEqual([]);
    await dialog(mail).getByRole('textbox', { name: 'Password' }).fill('s3cret');
    await mail.evaluate(() => window.demo.slow('settings.set', 1500));
    await button(mail, 'Check and save').click();
    // The window is gone at once, and the page can be used.
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await expect(proxy).toContainText('SOCKS5, proxy.example, port 1080, as robin');
    await expect(proxy).toContainText('Your accounts are connecting again, now through the proxy.');
    await expect(proxy.getByRole('button', { name: 'Check' })).toBeDisabled();
    await button(mail, 'Import a key').click();
    await mail.keyboard.press('Escape');
    await expect(proxy).toContainText('A mail server can be reached through it.');
    await expect(proxy).toContainText('Personal: Up to date');
    expect((await calls<{ proxy: unknown }>(mail, 'settings.set')).at(-1)!.proxy).toEqual({ kind: 'socks5', host: 'proxy.example', port: 1080, username: 'robin', password: 's3cret' });

    // The stored one can be tried without its password, which nobody here knows.
    await proxy.getByRole('button', { name: 'Check' }).click();
    await expect.poll(() => calls(mail, 'accounts.sync_now')).toEqual([{ account_id: null }]);
    expect((await calls(mail, 'settings.try_proxy')).at(-1)).toEqual({ kind: 'socks5', host: 'proxy.example', port: 1080, username: 'robin', password: null });

    // It is not handed to another server.
    await proxy.getByRole('button', { name: 'Change' }).click();
    await expect(dialog(mail)).toContainText('Leave it empty to keep the present one.');
    await dialog(mail).getByLabel('Server').fill('elsewhere.example');
    await expect(dialog(mail)).toContainText('Enter it again: the present one was meant for another proxy.');
    await button(mail, 'Check and save').click();
    await expect(dialog(mail).getByRole('alert')).toContainText('Enter it again');
    await mail.keyboard.press('Escape');
    await button(mail, 'Discard').click();

    await proxy.getByRole('button', { name: 'Stop using it' }).click();
    await dialog(mail).getByRole('button', { name: 'Connect directly' }).click();
    await expect(proxy).toContainText('Postrider connects directly.');
    await expect(proxy).toContainText('now directly');
    await expect(button(mail, 'Set up')).toBeFocused();
    await expect(proxy.getByRole('status')).toHaveCount(0);
  });

  test('a proxy that does not work can be used all the same, or is forgotten', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await button(mail, 'Set up').click();
    await button(mail, 'Tor, port 9050').click();
    await dialog(mail).getByLabel('Server').fill('silent.example');
    // Closed while it is being tried: then it is not wanted, and there is nothing to say about it.
    await mail.evaluate(() => window.demo.hold('settings.try_proxy'));
    await button(mail, 'Check and save').click();
    await dialog(mail).getByRole('button', { name: 'Cancel' }).click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await mail.evaluate(() => window.demo.release('settings.try_proxy'));
    await mail.waitForTimeout(900);
    expect(await calls(mail, 'settings.set')).toEqual([]);
    await expect(mail.locator('.toast')).toHaveCount(0);

    await button(mail, 'Set up').click();
    await button(mail, 'Tor, port 9050').click();
    await dialog(mail).getByLabel('Server').fill('silent.example');
    await expect(button(mail, 'Use it anyway')).toHaveCount(0);
    await button(mail, 'Check and save').click();
    await expect(dialog(mail)).toContainText('Proxy: silent.example did not answer');
    await button(mail, 'Use it anyway').click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    const proxy = section(mail, 'Proxy');
    await expect(proxy).toContainText('SOCKS5, silent.example, port 9050');
    await expect(proxy).toContainText('Personal: Interrupted');
    await expect(proxy).not.toContainText('can be reached through it');

    // The accounts know what to suspect.
    await mail.evaluate(() => { location.hash = '#/settings/accounts'; });
    await mail.getByRole('article', { name: 'Personal' }).getByRole('button', { name: 'Proxy settings' }).click();
    await expect(dialog(mail, 'Proxy').getByLabel('Server')).toHaveValue('silent.example');
  });

  test('ids for signing in are checked for what they look like', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await button(mail, 'Enter the client ID for Google').click();
    await dialog(mail).getByRole('textbox', { name: 'Client ID', exact: true }).fill('12345');
    await button(mail, 'Save').click();
    await expect(dialog(mail).getByRole('alert').first()).toContainText('.apps.googleusercontent.com');
    await dialog(mail).getByRole('textbox', { name: 'Client ID', exact: true }).fill('12345-abc.apps.googleusercontent.com');
    await dialog(mail).getByLabel('Client secret').fill('GOCSPX-demo');
    await button(mail, 'Save').click();
    const ids = section(mail, 'Client IDs for signing in');
    await expect(ids).toContainText('12345-abc.apps.googleusercontent.com');
    await button(mail, 'Change the client ID for Google').click();
    await button(mail, 'Remove').click();
    await expect(ids).not.toContainText('12345-abc');
    await button(mail, 'Undo').click();
    await expect(ids).toContainText('12345-abc');
  });

  test('erasing needs more than a click', async ({ mail }) => {
    await open(mail, '?still#/settings/security');
    await button(mail, 'Erase').click();
    const go = button(mail, 'Erase everything');
    await expect(go).toBeDisabled();
    await expect(dialog(mail)).toContainText('Your encryption key is lost.');
    await mail.keyboard.type('eras');
    await mail.keyboard.press('Enter');
    expect(await calls(mail, 'app.reset')).toEqual([]);
    await mail.keyboard.type('e');
    await expect(go).toBeEnabled();
    // The colour that warns is still there under the mouse, in the moment before the click.
    await go.hover();
    const [red, green] = await go.evaluate(async (n) => {
      await Promise.all(n.getAnimations().map((a) => a.finished));
      return getComputedStyle(n).backgroundColor.match(/\d+/g)!.map(Number);
    });
    expect(red).toBeGreaterThan(2 * green!);
    await go.click();
    await expect(mail).toHaveURL(/add/);
    await expect(mail.getByText('Harbour chart')).toHaveCount(0);
  });
});

// Text for screen readers is positioned. Without a frame in the page it lies in the document, and a search for text or a selection then moves the whole window.
for (const [page, content] of Object.entries({ labels: 'Reading room bookings', filters: 'What to do with it', contacts: 'Ada Abara', security: 'Erase this device', compose: 'New template' })) {
  test(`the window itself does not scroll behind “${page}”`, async ({ mail }) => {
    await mail.setViewportSize({ width: 760, height: 480 });
    await open(mail, `?full&still#/settings/${page}`);
    if (page === 'filters') await button(mail, 'New filter').click();
    await expect(mail.getByText(content).first()).toBeAttached();
    expect(await mail.evaluate(() => document.scrollingElement!.scrollHeight - innerHeight)).toBe(0);
  });
}
