// What went wrong when somebody tried to break the settings, one test for each.
import type { Page } from '@playwright/test';
import type { Account, Method, Settings } from '../src/lib/ipc/client';
import { expect, fail, open, row, rpc, test } from './demo';

const calls = <T = Record<string, unknown>>(page: Page, method: Method) => page.evaluate((m) => window.demo.calls.filter((c) => c.method === m).map((c) => c.params), method) as Promise<T[]>;
const slow = (page: Page, method: Method, ms: number) => page.evaluate(([m, t]) => window.demo.slow(m, t), [method, ms] as const);
const button = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: typeof name === 'string' });
const field = (page: Page, name: string) => page.getByRole('textbox', { name, exact: true });
const dialog = (page: Page, name?: string | RegExp) => page.getByRole('dialog', { name }).last();
const item = (page: Page, name: string | RegExp) => page.getByRole('menuitem', { name });

test.describe('contacts', () => {
  const contacts = '?still#/settings/contacts';

  test('are asked for once, not all the time', async ({ mail }) => {
    await open(mail, contacts);
    await expect(row(mail, 'Dana Whitlock')).toBeVisible();
    await mail.waitForTimeout(600);
    expect(await calls(mail, 'contacts.list')).toHaveLength(1);
  });

  test('the window of one leads to writing, to the mail, and to deleting', async ({ mail }) => {
    const show = async () => { await open(mail, contacts); await row(mail, 'Dana Whitlock').click(); };
    await show();
    await button(mail, 'Write').click();
    await expect.poll(() => calls(mail, 'compose.start')).toHaveLength(1);
    await expect(mail.getByRole('dialog', { name: 'Dana Whitlock' })).toHaveCount(0);
    await show();
    await button(mail, 'Show mail').click();
    await expect(row(mail, 'Contract for the archive project')).toBeVisible();
    await show();
    await button(mail, 'Delete').click();
    await expect(row(mail, 'Dana Whitlock')).toHaveCount(0);
    await button(mail, 'Undo').click();
    await expect(row(mail, 'Dana Whitlock')).toBeVisible();
  });

  test('the key for deleting takes one at a time, however it is pressed', async ({ mail }) => {
    await open(mail, contacts);
    await slow(mail, 'contacts.delete', 400);
    await expect(row(mail, 'Dana Whitlock')).toBeVisible();
    await mail.getByRole('grid').focus();
    await mail.keyboard.press('Home');
    // Pressed twice before the engine has answered, that is the first and the second.
    await mail.keyboard.press('Delete');
    await mail.keyboard.press('Delete');
    await expect.poll(() => calls(mail, 'contacts.delete')).toHaveLength(2);
    const [one, two] = await calls(mail, 'contacts.delete');
    expect(one!.contact_id).not.toBe(two!.contact_id);
    // Held down, it is still one.
    await mail.keyboard.down('Delete');
    for (let i = 0; i < 5; i++) await mail.keyboard.down('Delete');
    await mail.keyboard.up('Delete');
    await expect.poll(() => calls(mail, 'contacts.delete')).toHaveLength(3);
    await mail.waitForTimeout(300);
    expect(await calls(mail, 'contacts.delete')).toHaveLength(3);
  });

  test('somebody who could not be saved is named, also when the window was left', async ({ mail }) => {
    await open(mail, contacts);
    await row(mail, 'Dana Whitlock').click();
    await mail.getByLabel('Inbox tab for their mail').selectOption('Updates');
    await fail(mail, 'contacts.save');
    await mail.evaluate(() => window.demo.hold('contacts.save'));
    await button(mail, 'Save').click();
    await button(mail, 'Cancel').click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await mail.evaluate(() => window.demo.release('contacts.save'));
    await expect(mail.getByText('“Dana Whitlock” did not work. There is no connection.')).toBeVisible();
  });

  test('an export says whose addresses are in the file, whatever list is shown by then', async ({ mail }) => {
    await open(mail, contacts);
    await mail.evaluate(() => { window.demo.choose('/home/robin/people.vcf'); window.demo.hold('contacts.export'); });
    await button(mail, 'Export').click();
    await item(mail, /^vCard/).click();
    await expect.poll(() => calls(mail, 'contacts.export')).toHaveLength(1);
    await mail.getByRole('radio', { name: 'Saved' }).check({ force: true });
    await mail.evaluate(() => window.demo.release('contacts.export'));
    await expect(mail.getByText('Your contacts are in people.vcf')).toBeVisible();
  });

  test('everything that was decided in the window is done, also when it is left meanwhile', async ({ mail }) => {
    await open(mail, contacts);
    await row(mail, 'Dana Whitlock').click();
    await mail.getByLabel('Inbox tab for their mail').selectOption('Updates');
    await mail.getByRole('switch', { name: 'Always show pictures in their mail' }).check();
    await mail.evaluate(() => window.demo.hold('contacts.save'));
    await button(mail, 'Save').click();
    await button(mail, 'Cancel').click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await mail.evaluate(() => window.demo.release('contacts.save'));
    await expect.poll(() => calls(mail, 'senders.trust')).toEqual([{ sender: 'dana.whitlock@oldharbour.example', allow_images: true }]);
    expect(await calls(mail, 'contacts.save')).toMatchObject([{ email: 'dana.whitlock@oldharbour.example', category: 'updates' }]);
    await row(mail, 'Dana Whitlock').click();
    await expect(mail.getByLabel('Inbox tab for their mail')).toHaveValue('updates');
    await mail.getByLabel('Inbox tab for their mail').selectOption('Decided as usual');
    await button(mail, 'Save').click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    expect((await calls(mail, 'contacts.save'))[1]).toMatchObject({ category: null });
  });

  test('the second half of a double click does not land on what is behind the window', async ({ mail }) => {
    await open(mail, '?still&full#/settings/contacts');
    await button(mail, 'New contact').click();
    await field(mail, 'Name').fill('Zelda Quist');
    await field(mail, 'Address').fill('zelda@quist.example');
    const box = (await button(mail, 'Save').boundingBox())!;
    const at = [box.x + 9, box.y + 9] as const;
    // It comes as soon as the window is gone. From out here it could come too late to be one.
    await mail.evaluate(([x, y]) => {
      const second = new Promise<string>((done) => {
        new MutationObserver((_, watch) => {
          if (document.querySelector('dialog')) return;
          watch.disconnect();
          const below = document.elementFromPoint(x, y)!;
          below.dispatchEvent(new MouseEvent('click', { detail: 2, bubbles: true, cancelable: true }));
          done(below.closest('[role=row]')?.textContent ?? '');
        }).observe(document.body, { childList: true, subtree: true });
      });
      Object.assign(window, { second });
    }, at);
    await mail.mouse.click(...at);
    expect(await mail.evaluate(() => (window as unknown as { second: Promise<string> }).second)).not.toBe('');
    await mail.waitForTimeout(200);
    await expect(mail.getByRole('dialog')).toHaveCount(0);
  });
});

test.describe('filters', () => {
  /** A new filter that stars something. */
  async function create(page: Page, address = '?still#/settings/filters'): Promise<void> {
    await open(page, address);
    await button(page, 'New filter').click();
    await page.getByLabel('Star it').check();
  }

  test('a mistake in the search is found before it is saved, however fast that is', async ({ mail }) => {
    await create(mail);
    await field(mail, 'Has the words').fill('after:soon');
    await mail.keyboard.press('Enter');
    await expect(field(mail, 'Has the words')).toBeFocused();
    await expect(field(mail, 'Has the words')).toHaveAccessibleDescription(/^Unknown date/);
    expect(await calls(mail, 'rules.save')).toEqual([]);
    // What was wrong with the last search says nothing about this one.
    await field(mail, 'Has the words').fill('atlas');
    await mail.keyboard.press('Enter');
    await expect.poll(async () => (await calls(mail, 'rules.save')).map((r) => r.query)).toEqual(['atlas']);
  });

  test('a size that is none is not left out in silence', async ({ mail }) => {
    await create(mail);
    await field(mail, 'From').fill('dana');
    for (const size of ['-5', '2e', '0']) {
      await field(mail, 'Size').fill(size);
      await mail.keyboard.press('Enter');
      await expect(field(mail, 'Size')).toHaveAccessibleDescription('Enter the size as a number, for example 5 or 2.5.');
    }
    expect(await calls(mail, 'rules.save')).toEqual([]);
    await field(mail, 'Size').fill('2,5');
    await mail.keyboard.press('Enter');
    await expect.poll(async () => (await calls(mail, 'rules.save')).map((r) => r.query)).toEqual(['from:dana larger:2.5M']);
  });

  test('a label is found by typing, and a new one is made on the way', async ({ mail }) => {
    await create(mail);
    await mail.getByLabel('In the account').selectOption({ label: 'Tidewater' });
    await button(mail, 'Add a label').click();
    const find = mail.getByRole('combobox', { name: 'Find a label' });
    await expect(find).toBeFocused();
    await mail.keyboard.type('CONT');
    await expect(mail.getByRole('listbox', { name: 'Labels' }).getByRole('option')).toHaveText(['Contracts', 'New label “CONT”']);
    await mail.keyboard.press('Enter');
    await expect(button(mail, 'Remove label Contracts')).toBeVisible();
    await expect(button(mail, 'Add a label')).toBeFocused();
    await mail.keyboard.press('Enter');
    await mail.keyboard.type('Harbours');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail, 'New label').getByRole('textbox')).toHaveValue('Harbours');
    await mail.keyboard.press('Enter');
    await expect(button(mail, 'Remove label Harbours')).toBeVisible();
    await expect(find).toHaveCount(0);
  });

  test('a search that the fields cannot express stays as it is when something else is changed', async ({ mail }) => {
    await open(mail, '?still#/settings/filters');
    const odd = '(from:a OR subject:b)  -{c d} FROM:Dana larger:5M larger:2M';
    await rpc(mail, 'rules.save', { id: 0, name: 'Odd', account_id: null, enabled: true, query: odd, actions: [{ type: 'mark_read' }], stop: false, position: 0, on_server: false, server_note: null });
    const nav = mail.getByRole('navigation', { name: 'Settings' });
    await nav.getByRole('button', { name: 'General' }).click();
    await nav.getByRole('button', { name: 'Filters' }).click();
    await button(mail, /^Odd /).click();
    await expect(field(mail, 'Doesn’t have')).toHaveValue('{c d}');
    await mail.getByLabel('Star it').check();
    await button(mail, 'Save').click();
    await expect.poll(async () => (await calls(mail, 'rules.save')).map((r) => r.query)).toEqual([odd]);
  });

  test('several can be switched at once, without the first answer putting the others back', async ({ mail }) => {
    await open(mail, '?still&full#/settings/filters');
    const switches = mail.getByRole('main').getByRole('switch');
    await expect(switches).toHaveCount(4);
    const before = await switches.evaluateAll((all) => all.map((e) => (e as HTMLInputElement).checked));
    await slow(mail, 'rules.save', 500);
    // What each of them shows, whenever it changes.
    await mail.evaluate(() => {
      const w = window as unknown as { shown: string[] };
      w.shown = [];
      const look = () => { const now = [...document.querySelectorAll<HTMLInputElement>('main [role=switch]')].map((e) => (e.checked ? 'on' : 'off')).join(' '); if (w.shown.at(-1) !== now) w.shown.push(now); requestAnimationFrame(look); };
      look();
    });
    await switches.nth(0).click();
    await mail.waitForTimeout(200);
    await switches.nth(1).click();
    await expect.poll(async () => (await calls(mail, 'rules.list')).length).toBeGreaterThan(1);
    await mail.waitForTimeout(700);
    const [a, b, ...rest] = before;
    const line = (...on: (boolean | undefined)[]) => [...on, ...rest].map((x) => (x ? 'on' : 'off')).join(' ');
    expect(await mail.evaluate(() => (window as unknown as { shown: string[] }).shown)).toEqual([line(a, b), line(!a, b), line(!a, !b)]);
  });

  test('a deleted one that cannot be brought back is not given up', async ({ mail }) => {
    await open(mail, '?still#/settings/filters');
    await button(mail, 'More for Code review mail').click();
    await item(mail, 'Delete').click();
    await fail(mail, 'rules.save');
    await button(mail, 'Undo').click();
    await expect(mail.getByText('That could not be undone. There is no connection.')).toBeVisible();
    await button(mail, 'Try again').click();
    await expect(mail.getByText('Filter “Code review mail” is back')).toBeVisible();
    await expect(mail.getByRole('switch', { name: 'Use Code review mail' })).toBeChecked();
  });
});

test.describe('labels and folders', () => {
  test('a refused choice of a standard folder is not shown as taken', async ({ mail }) => {
    await open(mail, '?still&full#/settings/labels');
    const archive = mail.getByRole('region', { name: 'Tidewater' }).getByLabel('Archive', { exact: true });
    const before = await archive.inputValue();
    await fail(mail, 'mailboxes.update');
    await archive.selectOption({ label: 'Projects' });
    await expect(mail.getByText('There is no connection.')).toBeVisible();
    await expect(archive).toHaveValue(before);
  });

  test('a folder can go back into the standard one that it is in', async ({ mail }) => {
    await open(mail, '?still&full#/settings/labels');
    // The page itself has no way to put one there, but other programs do.
    await rpc(mail, 'mailboxes.create', { account_id: 2, name: 'Letters', parent_id: 202, kind: 'folder', color: null });
    await mail.getByRole('table', { name: 'Folders in Tidewater' }).getByRole('button', { name: /^Letters/ }).click();
    const inside = dialog(mail, 'Edit Letters').getByLabel('Inside');
    await expect(inside).toHaveValue('202');
    await inside.selectOption({ label: 'Projects' });
    await inside.selectOption({ label: 'Sent' });
    await expect(inside).toHaveValue('202');
  });

  test('a colour can be chosen in the menu of the sidebar', async ({ mail }) => {
    await mail.getByRole('link', { name: 'Family' }).or(button(mail, 'Family')).first().click({ button: 'right' });
    await item(mail, 'Colour').click();
    await mail.getByRole('dialog', { name: 'Colour' }).getByRole('button').nth(3).click();
    await expect.poll(async () => (await calls(mail, 'mailboxes.update')).map((c) => c.color)).toEqual(['#6a5acd']);
  });
});

test('snoozing from the list does it', async ({ mail }) => {
  await mail.getByRole('row').nth(2).hover();
  await mail.getByRole('row').nth(2).getByRole('button', { name: /^Snooze/ }).click();
  await mail.getByRole('menu', { name: 'Snooze' }).getByRole('menuitem').first().click();
  await expect.poll(async () => (await calls(mail, 'actions.apply')).map((c) => (c.action as { type: string }).type)).toEqual(['snooze']);
});

test('mail that moves to a folder made on the way: the message names it', async ({ mail }) => {
  await open(mail, '?still&full#/inbox');
  await row(mail, 'Contract for the archive project').getByRole('checkbox', { name: 'Select' }).click();
  await mail.keyboard.press('v');
  await mail.keyboard.type('Harbour plans');
  await mail.keyboard.press('Enter');
  const ask = dialog(mail, 'New folder');
  await expect(ask.getByLabel('Name')).toHaveValue('Harbour plans');
  await mail.keyboard.press('Enter');
  await expect(mail.getByText('Conversation moved to Harbour plans')).toBeVisible();
  expect(await calls(mail, 'actions.apply')).toMatchObject([{ action: { type: 'move', mailbox_id: expect.any(Number) } }]);
});

test('what is typed while the palette is still coming does nothing to the mail', async ({ mail }) => {
  await mail.keyboard.press('ArrowDown');
  await mail.evaluate(() => { window.demo.calls.length = 0; });
  await mail.keyboard.press('Control+k');
  // Archive, star, spam and delete, if they were keys.
  await mail.keyboard.type('es!#');
  await expect(mail.getByRole('dialog', { name: 'Command palette' })).toBeVisible();
  expect(await calls(mail, 'actions.apply')).toEqual([]);
  // Nor is what was pressed beside its field.
  await mail.evaluate(() => (document.activeElement as HTMLElement).blur());
  await mail.keyboard.type('e');
  expect(await calls(mail, 'actions.apply')).toEqual([]);
  await mail.keyboard.press('Escape');
  await expect(mail.getByRole('dialog')).toHaveCount(0);
  await mail.keyboard.type('s');
  await expect.poll(() => calls(mail, 'actions.apply')).toHaveLength(1);
});

test.describe('templates and signatures', () => {
  test('a double click deletes one template, not the next one as well', async ({ mail }) => {
    await open(mail, '?still#/settings/compose');
    const bins = mail.getByRole('button', { name: /^Delete / });
    await expect(bins).toHaveCount(2);
    await bins.first().dblclick();
    await expect(mail.getByText(/^Template “.*” deleted$/)).toBeVisible();
    await expect(bins).toHaveCount(1);
    expect(await calls(mail, 'templates.delete')).toHaveLength(1);
  });

  test('Tab goes through the signature and on to what is below it', async ({ mail }) => {
    await open(mail, '?still#/settings/accounts');
    await button(mail, 'Details of Tidewater').click();
    await button(mail, /^Edit robin\.okafor@/).click();
    const form = dialog(mail, 'Edit address');
    const text = form.getByRole('textbox', { name: 'Signature' });
    // From the buttons above it one arrives at the first letter. The window belongs to an entry in the list of accounts,
    // and the editor took that for a list in the text, to be indented.
    await form.getByRole('button', { name: 'Bold' }).focus();
    await mail.keyboard.press('Tab');
    await expect(text).toBeFocused();
    await mail.keyboard.press('Tab');
    await expect(form.getByLabel('OpenPGP key')).toBeFocused();
    await mail.keyboard.press('Shift+Tab');
    await expect(text).toBeFocused();
    // In a list of its own it indents, as everywhere.
    await mail.keyboard.press('ControlOrMeta+a');
    await mail.keyboard.type('One');
    await form.getByRole('button', { name: 'Bulleted list' }).click();
    await text.press('End');
    await mail.keyboard.press('Enter');
    await mail.keyboard.type('Two');
    await mail.keyboard.press('Home');
    await mail.keyboard.press('Tab');
    await expect(text.locator('ul ul')).toHaveText('Two');
    await expect(text).toBeFocused();
  });

  test('what is being saved cannot be changed any more, but can be left', async ({ mail }) => {
    await open(mail, '?still#/settings/accounts');
    await button(mail, 'Details of Tidewater').click();
    await button(mail, /^Edit robin\.okafor@/).click();
    const form = dialog(mail, 'Edit address');
    await form.getByRole('textbox', { name: 'Signature' }).click();
    await mail.keyboard.type('First. ');
    await slow(mail, 'identities.save', 1200);
    await fail(mail, 'identities.save');
    await form.getByRole('button', { name: 'Save' }).click();
    // An editor for formatted text knows nothing of forms that are switched off.
    await expect(form.getByRole('button', { name: 'One moment…' })).toBeVisible();
    await form.getByRole('textbox', { name: 'Signature' }).click({ force: true });
    await mail.keyboard.type('Second. ');
    await expect(form.getByText('Second.')).toHaveCount(0);
    // It is on its way, so there is nothing to discard.
    await form.getByRole('button', { name: 'Cancel' }).click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await expect(mail.getByText('“Edit address” did not work. There is no connection.')).toBeVisible();
  });
});

test.describe('accounts', () => {
  const accounts = '?still#/settings/accounts';

  test('files are imported all the same when the window is closed while their folder is being made', async ({ mail }) => {
    await open(mail, accounts);
    await button(mail, 'Details of Tidewater').click();
    await mail.evaluate(() => { window.demo.choose(['/home/robin/2019.mbox', '/home/robin/2020.mbox']); window.demo.hold('mailboxes.create'); });
    await button(mail, 'Import mail').click();
    const form = dialog(mail, 'Import mail from 2 files');
    await form.getByRole('button', { name: 'Import', exact: true }).click();
    await form.getByRole('button', { name: 'Cancel' }).click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await mail.evaluate(() => window.demo.release('mailboxes.create'));
    await expect.poll(() => calls(mail, 'mailboxes.import')).toMatchObject([{ paths: ['/home/robin/2019.mbox', '/home/robin/2020.mbox'] }]);
  });

  test('a new password for outgoing mail alone needs no other', async ({ mail }) => {
    await open(mail, accounts);
    await mail.evaluate(() => window.demo.status({ state: 'error', error: { kind: 'auth', message: 'The server did not accept the password.', server: 'outgoing' } }, 2));
    await button(mail, 'Enter password').click();
    const outgoing = mail.getByLabel('Password for sending');
    await expect(outgoing).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toHaveText('Enter the password for sending.');
    await outgoing.fill('right');
    await mail.keyboard.press('Enter');
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    expect(await calls(mail, 'accounts.update')).toMatchObject([{ account_id: 2, config: null, password: null, smtp_password: { type: 'own', password: 'right' } }]);
  });

  test('the others can be put into order after one was removed that was open', async ({ mail }) => {
    await open(mail, accounts);
    const [{ config }] = (await rpc(mail, 'app.bootstrap', {})).accounts as [Account];
    await rpc(mail, 'accounts.add', { email: 'letters@okafor.example', name: 'Letters', display_name: '', color: null, config, password: 'x', smtp_password: null, oauth_flow: null });
    await button(mail, 'Details of Tidewater').click();
    await expect(button(mail, /^Move /)).toHaveCount(0);
    await button(mail, 'Remove…').click();
    await dialog(mail).getByRole('button', { name: /^Remove/ }).click();
    await expect(mail.getByRole('article')).toHaveCount(2);
    await button(mail, 'Move Personal, 1 of 2').press('ArrowDown');
    await expect(mail.getByRole('article').first()).toHaveAccessibleName('Letters');
    await expect.poll(() => calls(mail, 'accounts.reorder')).toEqual([{ account_ids: [3, 1] }]);
  });

  test('what would be lost is counted when it is asked for, because nobody says when it changes', async ({ mail }) => {
    await open(mail, accounts);
    const now = await rpc(mail, 'app.bootstrap', {});
    const later = { ...now, accounts: now.accounts.map((a) => (a.id === 2 ? { ...a, only_here: 12 } : a)) };
    const asked = async () => (await calls(mail, 'app.bootstrap')).length;
    const before = await asked();
    await button(mail, 'Details of Tidewater').click();
    await expect.poll(asked).toBe(before + 1);
    await fail(mail, 'app.bootstrap');
    await button(mail, 'Remove…').click();
    // Without the number there is no question.
    await expect(mail.locator('.toast.error')).toContainText('There is no connection.');
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await mail.evaluate((b) => window.demo.answer('app.bootstrap', b), later);
    await button(mail, 'Remove…').click();
    await expect(dialog(mail, 'Remove Tidewater?')).toContainText('12 messages exist only on this computer');
    await expect(dialog(mail).getByRole('button', { name: 'Remove, and lose 12 messages' })).toBeVisible();
    await mail.keyboard.press('Escape');

    await open(mail, '?still#/settings/security');
    await expect(button(mail, 'Erase')).toBeVisible();
    await fail(mail, 'app.bootstrap');
    await button(mail, 'Erase').click();
    await expect(dialog(mail, 'Erase this device?')).toContainText('What exists only on this device could not be loaded.');
    await mail.evaluate((b) => { window.demo.answer('app.bootstrap', b); window.demo.hold('app.bootstrap'); }, later);
    await dialog(mail).getByRole('button', { name: 'Try again' }).click();
    await mail.evaluate(() => window.demo.release('app.bootstrap'));
    await expect(dialog(mail)).toContainText('12 messages exist only here and are lost');
  });

  test('a new sign-in can be called off to the last moment, and is reported to somebody who has left', async ({ mail }) => {
    await open(mail, accounts);
    await mail.evaluate(() => {
      const server = { port: 993, tls: 'implicit', username: 'robin.okafor@tidewater.example', auth: 'auto' } as const;
      window.demo.stored({
        account: { id: 2, config: { incoming: { protocol: 'imap', server: { ...server, host: 'imap.gmail.com' } }, outgoing: { protocol: 'smtp', server: { ...server, host: 'smtp.gmail.com', port: 465 } }, sieve: null, sign_in: { type: 'oauth', provider: { type: 'google' } } } },
        settings: { oauth_clients: [{ provider: { type: 'google' }, client_id: 'x', client_secret: null }] },
      });
      window.demo.status({ state: 'error', error: { kind: 'auth', message: 'Google wants you to sign in again.' } }, 2);
    });
    /** The browser has answered, and the account is being updated with it. */
    const signedIn = async (times: number) => {
      await button(mail, 'Sign in again').click();
      await expect(dialog(mail, 'Go on in your browser')).toBeVisible();
      await mail.evaluate(() => window.demo.browser());
      await expect.poll(() => calls(mail, 'accounts.update')).toHaveLength(times);
    };
    // What becomes of a call is settled when it begins.
    await mail.evaluate(() => { window.demo.fail('accounts.update', { kind: 'cancelled', message: 'This was cancelled' }); window.demo.hold('accounts.update'); });
    await signedIn(1);
    await mail.keyboard.press('Escape');
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    expect(await calls(mail, 'accounts.cancel_setup')).toHaveLength(1);
    await mail.evaluate(() => window.demo.release('accounts.update'));
    // Whoever goes elsewhere wants it all the same.
    await fail(mail, 'accounts.update');
    await mail.evaluate(() => window.demo.hold('accounts.update'));
    await signedIn(2);
    await mail.goto('?still#/inbox');
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await mail.evaluate(() => window.demo.release('accounts.update'));
    await expect(mail.locator('.toast')).toHaveText(/^The connection of Tidewater was not changed\. There is no connection\./);
    expect(await calls(mail, 'accounts.cancel_setup')).toHaveLength(1);
  });
});

test.describe('security', () => {
  const security = '?still&full#/settings/security';

  test('a passphrase that could not be set is reported, also when its window was left', async ({ mail }) => {
    await open(mail, security);
    await button(mail, 'Set a passphrase').click();
    for (const name of ['New passphrase', 'The same again']) await mail.getByLabel(name).fill('correct horse battery staple');
    await fail(mail, 'app.set_passphrase');
    await slow(mail, 'app.set_passphrase', 500);
    await button(mail, 'Set passphrase').click();
    await mail.keyboard.press('Escape');
    // It is on its way, so there is nothing to lose and nothing to ask.
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await expect(mail.getByText('The passphrase was not set. There is no connection.')).toBeVisible();
  });

  test('a backup of a key asks before its passphrase is thrown away, and says if it was not saved', async ({ mail }) => {
    await open(mail, security);
    await mail.getByRole('list', { name: 'Your keys' }).getByRole('button').first().click();
    await button(mail, 'Save a backup').click();
    await mail.getByLabel('New passphrase').fill('correct horse battery staple');
    await mail.mouse.click(5, 5);
    await expect(dialog(mail, 'Discard your changes?')).toBeVisible();
    await button(mail, 'Keep editing').click();
    await mail.getByLabel('The same again').fill('correct horse battery staple');
    await mail.evaluate(() => window.demo.choose('/home/robin/key.asc'));
    await fail(mail, 'keys.export');
    await slow(mail, 'keys.export', 500);
    await button(mail, 'Choose where to save').click();
    await expect.poll(() => calls(mail, 'keys.export')).toHaveLength(1);
    await mail.keyboard.press('Escape');
    await expect(mail.getByText('The backup of your key was not saved. There is no connection.')).toBeVisible();
  });

  test('an address whose key is looked for stays until there is an answer', async ({ mail }) => {
    await open(mail, security);
    const look = dialog(mail, 'Look for a key');
    await button(mail, 'Look for a key').click();
    await mail.keyboard.type('hanna');
    await mail.keyboard.press('Enter');
    await expect(look).toContainText('This is not a mail address.');
    await expect(look.getByLabel('Address')).toHaveValue('hanna');
    expect(await calls(mail, 'keys.lookup')).toEqual([]);
    await fail(mail, 'keys.lookup');
    await look.getByLabel('Address').fill('hanna@weiss-druck.example');
    await mail.keyboard.press('Enter');
    await expect(look).toContainText('There is no connection.');
    await expect(look.getByLabel('Address')).toHaveValue('hanna@weiss-druck.example');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail, 'Hanna Weiss')).toBeVisible();
    expect(await calls(mail, 'keys.lookup')).toHaveLength(2);
  });

  test('a key that is found late does not take the place of what was opened meanwhile', async ({ mail }) => {
    await open(mail, security);
    await mail.evaluate(() => window.demo.hold('keys.lookup'));
    await button(mail, 'Look for a key').click();
    await mail.keyboard.type('hanna@weiss-druck.example');
    await mail.keyboard.press('Enter');
    await expect(button(mail, 'Looking…')).toBeVisible();
    await button(mail, 'Import a key').click();
    await mail.getByLabel('Key as text').fill('-----BEGIN PGP PUBLIC KEY BLOCK-----');
    await mail.evaluate(() => window.demo.release('keys.lookup'));
    await expect(mail.getByText('The key for hanna@weiss-druck.example was found and is in the list now')).toBeVisible();
    await expect(mail.getByLabel('Key as text')).toHaveValue('-----BEGIN PGP PUBLIC KEY BLOCK-----');
  });

  test('text can be selected with the mouse beyond the edge of a question', async ({ mail }) => {
    await open(mail, security);
    await button(mail, 'Look for a key').click();
    await mail.keyboard.type('hanna@weiss-druck.example');
    const at = (await dialog(mail).getByLabel('Address').boundingBox())!;
    await mail.mouse.move(at.x + 150, at.y + 12);
    await mail.mouse.down();
    await mail.mouse.move(at.x - 120, at.y + 12, { steps: 4 });
    await mail.mouse.up();
    await expect(dialog(mail).getByLabel('Address')).toHaveValue('hanna@weiss-druck.example');
    await mail.mouse.click(5, 5);
    await expect(mail.getByRole('dialog')).toHaveCount(0);
  });

  test('shows sign-in servers of its own, whatever their addresses look like', async ({ mail }) => {
    await open(mail, security);
    const client = (issuer: string): Settings['oauth_clients'][number] => ({ provider: { type: 'custom', issuer }, client_id: 'postrider', client_secret: null });
    const { settings } = await rpc(mail, 'app.bootstrap', {});
    await rpc(mail, 'settings.set', { ...settings, oauth_clients: ['https://login.example.org/a', 'https://login.example.org/a/', 'https://login.example.org/b', 'not an address'].map(client) });
    await expect(button(mail, 'Change the client ID for login.example.org/a')).toHaveCount(2);
    await expect(button(mail, 'Change the client ID for login.example.org/b')).toBeVisible();
    await expect(button(mail, 'Change the client ID for not an address')).toBeVisible();
    await expect(button(mail, 'Erase')).toBeVisible();
  });

  test('a passphrase that was typed is not thrown away by a click beside the window', async ({ mail }) => {
    await open(mail, security);
    await button(mail, 'Set a passphrase').click();
    await mail.keyboard.type('correct horse');
    await mail.mouse.click(5, 5);
    await expect(dialog(mail, 'Discard your changes?')).toBeVisible();
    await button(mail, 'Keep editing').click();
    await expect(dialog(mail, 'Set a passphrase').getByLabel('New passphrase')).toHaveValue('correct horse');
    // Nothing typed, nothing to ask.
    await dialog(mail, 'Set a passphrase').getByLabel('New passphrase').fill('');
    await mail.mouse.click(5, 5);
    await expect(mail.getByRole('dialog')).toHaveCount(0);
  });

  test('the field that finds a sender stays as long as it hides some', async ({ mail }) => {
    await open(mail, security);
    for (let i = 1; i <= 9; i++) await rpc(mail, 'senders.block', { sender: `news${i}@shop.example`, blocked: true });
    const find = mail.getByRole('searchbox', { name: 'Find in: Senders' });
    await find.fill('shop.example');
    const found = mail.getByRole('list', { name: 'Senders' }).getByRole('listitem');
    await expect(found).toHaveCount(9);
    // Until there are so few that the field would not be needed.
    for (let n = 8; n >= 0; n--) { await button(mail, `Unblock news${n + 1}@shop.example`).click(); await expect(found).toHaveCount(n); }
    await expect(mail.getByText('Nothing here matches “shop.example”.')).toBeVisible();
    await expect(find).toHaveValue('shop.example');
    await find.press('Escape');
    await expect(found).not.toHaveCount(0);
  });
});

test.describe('the way in and out', () => {
  test('Escape and the arrow lead back to the mail that was open', async ({ mail }) => {
    await open(mail, '?still#/drafts');
    await expect(mail.getByRole('row').first()).toBeVisible();
    for (const leave of [() => mail.keyboard.press('Escape'), () => button(mail, 'Back to mail').click()]) {
      await button(mail, 'Settings').click();
      await expect(mail.getByRole('heading', { level: 1 })).toBeVisible();
      for (const page of ['Filters', 'Contacts', 'About']) await mail.getByRole('navigation', { name: 'Settings' }).getByText(page, { exact: true }).click();
      await expect(mail.getByRole('heading', { level: 1, name: 'About' })).toBeVisible();
      await leave();
      await expect(mail).toHaveURL(/#\/drafts$/);
    }
    // Where there was no mail before, it is the inbox.
    await open(mail, '?still#/settings/about');
    await expect(mail.getByRole('heading', { level: 1, name: 'About' })).toBeVisible();
    await mail.keyboard.press('Escape');
    await expect(mail.getByRole('row').first()).toBeVisible();
  });

  test('no word, name or address gets into the address of a page, wherever somebody goes', async ({ mail }) => {
    const seen: string[] = [];
    mail.on('framenavigated', (f) => { if (f === mail.mainFrame()) seen.push(f.url()); });
    const words = /dana|whitlock|oldharbour|kofi|mensah|luca|moretti|portolano|robin|harbour|tide|%20|%40/i;
    const search = mail.getByRole('combobox', { name: 'Search mail' });
    await search.fill('from:kofi tide');
    await mail.keyboard.press('Enter');
    await expect(mail).toHaveURL(/#\/search\/\d+$/);
    await open(mail, '?still#/settings/contacts');
    await row(mail, 'Dana Whitlock').click();
    await button(mail, 'Show mail').click();
    await row(mail, 'Contract for the archive project').click();
    await expect(mail).toHaveURL(/#\/search\/\d+\/t\/\d+$/);
    await open(mail, '?still#/settings/filters');
    await button(mail, 'New filter').click();
    await mail.getByRole('textbox', { name: 'From', exact: true }).fill('luca.moretti@portolano.example');
    await button(mail, 'Cancel').click();
    await button(mail, 'Discard').click();
    await open(mail, '?still#/add-account');
    await mail.getByLabel('Email address').fill('robin@harbour.example');
    await mail.keyboard.press('Enter');
    await expect(mail.getByRole('heading', { name: 'Sign in to harbour.example' })).toBeVisible();
    // Typed by hand, it is taken out at once.
    await mail.evaluate(() => { location.hash = '#/search/from%3Adana.whitlock%40oldharbour.example'; });
    await expect(search).toHaveValue('from:dana.whitlock@oldharbour.example');
    await expect(mail).toHaveURL(/#\/search\/\d+$/);
    expect(await mail.evaluate(() => JSON.stringify([document.title, history.state, { ...localStorage }, { ...sessionStorage }]))).not.toMatch(words);
    for (let i = 0; i < 6; i++) await mail.goBack().catch(() => null);
    const typed = /search\/from%3Adana\.whitlock%40oldharbour\.example$/;
    expect(seen.length).toBeGreaterThan(8);
    expect(seen.filter((url) => words.test(new URL(url).hash) && !typed.test(url))).toEqual([]);
    expect(seen.filter((url) => typed.test(url)).length).toBeLessThanOrEqual(1);
  });

  test('whose mail was looked for is nobody’s business but the page’s', async ({ mail }) => {
    await open(mail, '?still#/settings/contacts');
    await row(mail, 'Dana Whitlock').click();
    await button(mail, 'Show mail').click();
    await expect(row(mail, 'Contract for the archive project')).toBeVisible();
    await expect(mail.getByRole('combobox', { name: 'Search mail' })).toHaveValue(/dana\.whitlock@/);
    expect(await mail.evaluate(() => `${location.href} ${document.title} ${JSON.stringify(localStorage)}`)).not.toContain('dana');
    await row(mail, 'Contract for the archive project').click();
    await mail.goBack();
    await expect(mail.getByRole('combobox', { name: 'Search mail' })).toHaveValue(/dana\.whitlock@/);
  });
});

test('controls have short names that stay true, and what explains them is read after that', async ({ mail }) => {
  await open(mail, '?still&full#/settings/security');
  const lookup = mail.getByRole('switch', { name: 'Look for the keys of people I write to', exact: true });
  await expect(lookup).toHaveAccessibleDescription(/^When you encrypt a message, /);
  await expect(mail.getByRole('radio', { name: 'Leave them out until I ask', exact: true })).toHaveAccessibleDescription(/^A message with pictures offers /);
  await expect(button(mail, 'Unblock everyone at meridian-cu-verify.example')).toBeVisible();
  // Two keys for one address could not be told apart without opening them.
  const twins = mail.getByRole('list', { name: 'Keys of others' }).getByRole('button', { name: /^Kofi Mensah/ });
  await expect(twins).toHaveCount(2);
  const [a, b] = await twins.allInnerTexts();
  expect(a).toMatch(/created \d+ \p{L}+ \d{4}/u);
  expect(a).not.toBe(b);
  // “Hide it, pressed” and “… is on, off” said the opposite of what was the case.
  await button(mail, 'Set a passphrase').click();
  const eye = dialog(mail).getByRole('button', { name: 'Show what is typed', exact: true }).first();
  await expect(eye).toHaveAttribute('aria-pressed', 'false');
  await eye.click();
  await expect(eye).toHaveAttribute('aria-pressed', 'true');
  await mail.keyboard.press('Escape');
  await open(mail, '?still&full#/settings/filters');
  await expect(mail.getByRole('switch', { name: 'Use Old mailing list', exact: true })).not.toBeChecked();
});

test('a refused order is not read aloud as if it were true', async ({ mail }) => {
  await open(mail, '?still&full#/settings/filters');
  const said = mail.getByRole('main').getByRole('status');
  await button(mail, 'Move Code review mail, 1 of 4').press('ArrowDown');
  await expect(said).toHaveText('Code review mail is now number 2 of 4');
  await expect(button(mail, 'Move Code review mail, 2 of 4')).toBeFocused();
  await fail(mail, 'rules.reorder');
  await mail.keyboard.press('ArrowDown');
  await expect(mail.getByText('There is no connection.')).toBeVisible();
  await expect(button(mail, 'Move Code review mail, 2 of 4')).toBeVisible();
  await expect(said).toHaveText(/^(?:Code review mail is now number 2 of 4)?$/);
});

test('in the contrast themes of Windows, switches, colours and what is chosen can still be seen', async ({ mail }) => {
  await mail.emulateMedia({ forcedColors: 'active' });
  await open(mail, '?still#/settings/accounts');
  const paint = (l: import('@playwright/test').Locator, part?: string) => l.evaluate((e, p) => { const s = getComputedStyle(e, p); return [s.backgroundColor, s.borderColor, s.outlineStyle]; }, part);
  const use = mail.getByRole('switch', { name: 'Use Personal' });
  const page = await mail.evaluate(() => getComputedStyle(document.body).backgroundColor);
  // The knob must differ from what it is on, and the switch from the page.
  expect((await paint(use, '::after'))[0]).not.toBe((await paint(use))[0]);
  expect((await paint(use))[1]).not.toBe(page);
  await button(mail, 'Details of Personal').click();
  const swatch = mail.getByRole('radiogroup', { name: 'Colour' }).locator('label');
  expect((await paint(swatch.nth(1)))[0]).not.toBe((await paint(swatch.nth(2)))[0]);
  const nav = mail.getByRole('navigation', { name: 'Settings' });
  expect((await paint(nav.getByRole('button', { name: 'Accounts' })))[2]).toBe('solid');
  expect((await paint(nav.getByRole('button', { name: 'Writing' })))[2]).toBe('none');
});

test('no name is so long that something gets out of reach', async ({ mail }) => {
  // It goes through every page.
  test.slow();
  const long = 'W'.repeat(80);
  const nothing = { name: null, color: null, enabled: null, position: null, config: null, password: null, smtp_password: null, oauth_flow: null };
  await mail.setViewportSize({ width: 760, height: 620 });
  await open(mail, '?still&full#/settings/accounts');
  await rpc(mail, 'accounts.update', { ...nothing, account_id: 2, name: long });
  await rpc(mail, 'senders.block', { sender: `${'x'.repeat(64)}@${'y'.repeat(60)}.example`, blocked: true });
  await mail.evaluate((w) => window.demo.status({ state: 'error', error: { kind: 'protocol', message: `The server refused: ${w}` } }, 1), long);
  const wide = () => mail.evaluate(() => [...document.querySelectorAll('.settings .page, dialog, .toast')].filter((e) => e.scrollWidth > e.clientWidth + 1).map((e) => e.className || e.tagName));
  const go = (name: string) => mail.getByRole('navigation', { name: 'Settings' }).getByRole('button', { name, exact: true }).click();
  for (const name of ['General', 'Writing', 'Filters', 'Labels and folders', 'Contacts', 'Security and privacy', 'Notifications', 'About', 'Accounts']) {
    await go(name);
    await expect(mail.getByRole('heading', { level: 1, name })).toBeVisible();
    await mail.waitForTimeout(150);
    expect([name, await wide()]).toEqual([name, []]);
  }
  await button(mail, `Details of ${long}`).click();
  await button(mail, 'Remove…').click();
  expect(await wide()).toEqual([]);
  await dialog(mail).getByRole('button', { name: /^Remove/ }).click();
  await expect(mail.getByText(`${long} removed`)).toBeVisible();
  expect(await wide()).toEqual([]);
});
