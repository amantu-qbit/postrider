// Accounts, writing, notifications, keyboard, about. What the page says is checked together with what the engine was told.
import type { Locator, Page } from '@playwright/test';
import type { ApiError, CertificateProblem, Method, Settings } from '../src/lib/ipc/client';
import { expect, fail, open, row, test } from './demo';

const calls = <T = Record<string, unknown>>(page: Page, method: Method) => page.evaluate((m) => window.demo.calls.filter((c) => c.method === m).map((c) => c.params), method) as Promise<T[]>;
const button = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: typeof name === 'string' });
const toggle = (page: Page, name: string | RegExp) => page.getByRole('switch', { name });
const field = (page: Page, name: string) => page.getByRole('textbox', { name, exact: true });
const dialog = (page: Page, name?: string | RegExp) => page.getByRole('dialog', { name }).last();
const card = (page: Page, name: string) => page.getByRole('article', { name });
const network: ApiError = { kind: 'network', message: 'There is no connection.' };

/** The settings a page has asked to save, newest last. */
const saved = (page: Page) => calls<Settings>(page, 'settings.set');

test.describe('accounts', () => {
  const accounts = '?still#/settings/accounts';
  const certificate = (can_trust: boolean): CertificateProblem => ({
    host: 'mail.tidewater.example', port: 993, sha256: '9f'.repeat(32), subject: 'CN=mail.tidewater.example', issuer: 'CN=Harbour CA, O=Tidewater', not_after: 1_800_000_000, reason: 'Its issuer is not known', can_trust,
  });
  /** The second account, with its details open. */
  async function details(page: Page, address = accounts): Promise<void> {
    await open(page, address);
    await button(page, 'Details of Tidewater').click();
    await expect(page.getByRole('heading', { name: 'Addresses to send from' })).toBeVisible();
  }

  test('says how each one is doing', async ({ mail }) => {
    await open(mail, accounts);
    await expect(card(mail, 'Personal')).toContainText('IMAP at imap.okafor.example, sending through smtp.okafor.example');
    // The server tells by itself when there is something new, so nobody needs to know when it was asked.
    await expect(card(mail, 'Personal')).toContainText('Up to date');
    await expect(card(mail, 'Personal')).not.toContainText('checked');
    await expect(card(mail, 'Personal')).toContainText('3.4 GB of 15 GB used');
    await expect(card(mail, 'Tidewater')).toContainText('47 GB of 50 GB used, almost full');
    await mail.evaluate(() => { window.demo.status({ state: 'backfilling', done: 500, total: 2000 }, 1); window.demo.status({ state: 'offline' }, 2); });
    await expect(card(mail, 'Personal')).toContainText('Downloading older mail, 500 of 2,000');
    await expect(card(mail, 'Personal').getByRole('progressbar', { name: 'Older mail' })).toHaveAttribute('aria-valuenow', '25');
    await expect(card(mail, 'Tidewater')).toContainText('Offline. Continues when there is a connection.');
    await button(mail, 'Check Personal for mail now').click();
    await expect.poll(() => calls(mail, 'accounts.sync_now')).toEqual([{ account_id: 1 }]);
  });

  test('a name that is being typed stays when the engine sends all accounts again', async ({ mail }) => {
    await details(mail);
    await field(mail, 'Name').fill('Tidewater maps');
    await mail.evaluate(() => window.demo.stored({ account: { id: 1, name: 'Home' } }));
    await expect(card(mail, 'Home')).toBeVisible();
    await expect(field(mail, 'Name')).toHaveValue('Tidewater maps');
    await field(mail, 'Name').press('Enter');
    await expect(card(mail, 'Tidewater maps')).toBeVisible();
    expect(await calls(mail, 'accounts.update')).toEqual([expect.objectContaining({ account_id: 2, name: 'Tidewater maps', color: null })]);
  });

  test('a password that is refused can be entered again where the problem is shown', async ({ mail }) => {
    await open(mail, accounts);
    await mail.evaluate(() => window.demo.status({ state: 'error', error: { kind: 'auth', message: 'The server did not accept the password.', detail: 'NO [AUTHENTICATIONFAILED]', server: 'incoming' } }, 2));
    await expect(card(mail, 'Tidewater')).toContainText('Not signed in. The server did not accept the password.');
    await button(mail, 'Enter password').click();
    // Ready for typing.
    await expect(mail.getByLabel('Password', { exact: true })).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toHaveText('Enter the password.');
    await mail.keyboard.type('wrong');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toContainText('did not accept');
    expect(await mail.getByLabel('Password', { exact: true }).inputValue()).toBe('wrong');
    await expect(dialog(mail)).toContainText('mail programs need an app password');
    await dialog(mail).getByText('Details', { exact: true }).click();
    await expect(dialog(mail).getByText('[AUTHENTICATIONFAILED]')).toBeVisible();
    await mail.getByLabel('Password', { exact: true }).fill('right');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Signed in to Tidewater')).toBeVisible();
    expect((await calls(mail, 'accounts.update')).at(-1)).toMatchObject({ account_id: 2, config: null, password: 'right', smtp_password: null });
    await expect(card(mail, 'Tidewater')).toContainText('Up to date');
    // It is nowhere but in the request.
    expect(await mail.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }) + location.href + document.body.innerHTML)).not.toContain('right"');
  });

  test('new servers have to let us in before they are saved', async ({ mail }) => {
    await details(mail);
    await button(mail, 'Edit servers').click();
    const window = dialog(mail, 'Servers of Tidewater');
    await expect(window.getByLabel('Password', { exact: true })).toHaveCount(0);
    const host = window.getByRole('textbox', { name: 'Server' }).first();
    await host.fill('');
    await button(mail, 'Save').click();
    await expect(window.getByRole('alert').first()).toBeVisible();
    await expect(host).toBeFocused();
    await host.fill('imap2.tidewater.example');
    // The stored one is never sent to another server.
    await expect(window).toContainText('A stored one is never sent to a server it was not entered for.');
    await button(mail, 'Save').click();
    await expect(window.getByLabel('Password', { exact: true })).toBeFocused();
    expect(await calls(mail, 'accounts.update')).toEqual([]);
    await mail.keyboard.type('secret');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Servers of Tidewater saved')).toBeVisible();
    expect((await calls(mail, 'accounts.update'))[0]).toMatchObject({ password: 'secret', config: { incoming: { server: { host: 'imap2.tidewater.example', port: 993, tls: 'implicit' } } } });
    await expect(card(mail, 'Tidewater')).toContainText('IMAP at imap2.tidewater.example');
    await expect(button(mail, 'Edit servers')).toBeFocused();
  });

  test('no password travels without encryption, except to this computer', async ({ mail }) => {
    await details(mail);
    await button(mail, 'Edit servers').click();
    const window = dialog(mail, 'Servers of Tidewater');
    const encryption = window.getByLabel('Encryption').first();
    const host = window.getByRole('textbox', { name: 'Server' }).first();
    await expect(encryption.getByRole('option', { name: /^None/ })).toBeDisabled();
    await host.fill('localhost');
    await encryption.selectOption({ label: 'None (only on this computer)' });
    await expect(window.getByRole('alert')).toHaveCount(0);
    // Chosen for this computer, it does not hold for another one.
    await host.fill('imap.tidewater.example');
    await expect(window.getByRole('alert')).toBeVisible();
    await window.getByLabel('Password', { exact: true }).fill('secret');
    await button(mail, 'Save').click();
    await expect(window.getByRole('alert')).toBeVisible();
    expect(await calls(mail, 'accounts.update')).toEqual([]);
  });

  test('an unknown certificate is shown first, and trusted only for this server', async ({ mail }) => {
    await details(mail);
    await button(mail, 'Edit servers').click();
    const window = dialog(mail);
    await window.getByRole('textbox', { name: 'Server' }).first().fill('mail.selfsigned.example');
    await window.getByLabel('Password', { exact: true }).fill('secret');
    await button(mail, 'Save').click();
    await expect(dialog(mail, 'mail.selfsigned.example cannot prove its identity')).toContainText('Your password has not been sent there.');
    // Neither Return nor a click accepts it by accident.
    await mail.keyboard.press('Enter');
    const accept = button(mail, 'Always accept this certificate');
    await expect(accept).toBeDisabled();
    expect(await calls(mail, 'accounts.trust_certificate')).toEqual([]);
    await button(mail, 'Back').click();
    await expect(window.getByRole('textbox', { name: 'Server' }).first()).toHaveValue('mail.selfsigned.example');
    await expect(window.getByLabel('Password', { exact: true })).toHaveValue('secret');
    await button(mail, 'Save').click();
    await window.getByRole('checkbox', { name: /^I have compared the fingerprint/ }).check();
    await accept.click();
    await expect(mail.getByText('Servers of Tidewater saved')).toBeVisible();
    const [trust] = await calls(mail, 'accounts.trust_certificate');
    expect(trust).toMatchObject({ host: 'mail.selfsigned.example', port: 993, trusted: true });
    await expect(mail.getByRole('heading', { name: 'Certificates you accepted' })).toBeVisible();

    await button(mail, 'Stop trusting it').click();
    await dialog(mail, 'Stop trusting mail.selfsigned.example?').getByRole('button', { name: 'Stop trusting it' }).click();
    await expect.poll(() => calls(mail, 'accounts.trust_certificate')).toHaveLength(2);
    expect((await calls(mail, 'accounts.trust_certificate'))[1]).toEqual({ ...trust, trusted: false });
    await expect(mail.getByRole('heading', { name: 'Certificates you accepted' })).toHaveCount(0);
  });

  test('a certificate that must not be trusted cannot be', async ({ mail }) => {
    await open(mail, accounts);
    await mail.evaluate((c) => window.demo.status({ state: 'error', error: { kind: 'certificate', message: 'The server has another certificate than before.', server: 'incoming', certificate: c } }, 2), certificate(false));
    await button(mail, 'Show certificate').click();
    await expect(dialog(mail, 'mail.tidewater.example cannot prove its identity')).toContainText('9F:9F:9F:9F');
    await expect(dialog(mail)).toContainText('Harbour CA');
    await expect(button(mail, 'Always accept this certificate')).toHaveCount(0);
    await button(mail, 'Close').last().click();
    await mail.evaluate((c) => window.demo.status({ state: 'error', error: { kind: 'certificate', message: 'The certificate cannot be verified.', server: 'incoming', certificate: c } }, 2), certificate(true));
    await button(mail, 'Show certificate').click();
    await dialog(mail).getByRole('checkbox').check();
    await button(mail, 'Always accept this certificate').click();
    await expect.poll(() => calls(mail, 'accounts.trust_certificate')).toHaveLength(1);
    await expect.poll(() => calls(mail, 'accounts.sync_now')).toHaveLength(1);
  });

  test('asks before input is lost', async ({ mail }) => {
    await details(mail);
    await button(mail, 'Edit servers').click();
    await expect(field(mail, 'Server').first()).toBeFocused();
    await mail.keyboard.press('Escape');
    // Nothing was entered, so there is nothing to ask.
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    await button(mail, 'Edit servers').click();
    await dialog(mail).getByRole('textbox', { name: 'User name' }).first().fill('robin');
    await mail.keyboard.press('Escape');
    await dialog(mail, 'Discard your changes?').getByRole('button', { name: 'Keep editing' }).click();
    await expect(dialog(mail).getByRole('textbox', { name: 'User name' }).first()).toHaveValue('robin');
    await button(mail, 'Cancel').click();
    await dialog(mail, 'Discard your changes?').getByRole('button', { name: 'Discard' }).click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    expect(await calls(mail, 'accounts.update')).toEqual([]);
  });

  test('signs in again in the browser, or gives up', async ({ mail }) => {
    await open(mail, accounts);
    await mail.evaluate(() => {
      const server = { port: 993, tls: 'implicit', username: 'robin.okafor@tidewater.example', auth: 'auto' } as const;
      window.demo.stored({
        account: { id: 2, config: { incoming: { protocol: 'imap', server: { ...server, host: 'imap.gmail.com' } }, outgoing: { protocol: 'smtp', server: { ...server, host: 'smtp.gmail.com', port: 465 } }, sieve: null, sign_in: { type: 'oauth', provider: { type: 'google' } } } },
        settings: { oauth_clients: [{ provider: { type: 'google' }, client_id: 'x', client_secret: null }] },
      });
      window.demo.status({ state: 'error', error: { kind: 'auth', message: 'Google wants you to sign in again.' } }, 2);
    });
    await button(mail, 'Sign in again').click();
    await expect(dialog(mail, 'Go on in your browser')).toContainText('Sign in there as robin.okafor@tidewater.example');
    await button(mail, 'Cancel').click();
    await expect.poll(() => calls(mail, 'accounts.oauth_cancel')).toHaveLength(1);
    await button(mail, 'Sign in again').click();
    await expect(mail.getByText('Signed in to Tidewater')).toBeVisible({ timeout: 8_000 });
    expect((await calls(mail, 'accounts.update'))[0]).toMatchObject({ account_id: 2, oauth_flow: expect.any(String) });
    await expect(mail.getByRole('dialog')).toHaveCount(0);
  });

  test('a sign-in server that somebody entered is named before the browser goes there', async ({ mail }) => {
    await details(mail);
    await mail.evaluate(() => window.demo.stored({ account: { id: 2, config: {
      incoming: { protocol: 'jmap', session_url: 'https://jmap.tidewater.example/session', username: 'robin' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null,
      sign_in: { type: 'oauth', provider: { type: 'custom', issuer: 'https://login.tidewater.example' } },
    } } }));
    await button(mail, 'Sign in again').click();
    await expect(dialog(mail, 'Sign in to Tidewater')).toContainText('Your browser opens a page of login.tidewater.example, where you sign in as robin.okafor@tidewater.example.');
    expect(await calls(mail, 'accounts.oauth_start')).toEqual([]);
    await button(mail, 'Cancel').click();
  });

  test('another address to send from, with a signature, and back again', async ({ mail }) => {
    await details(mail);
    await button(mail, 'Add address').click();
    const window = dialog(mail, 'Add an address');
    await expect(field(mail, 'Address')).toBeFocused();
    await mail.keyboard.type('press@tidewater');
    await button(mail, 'Save').click();
    await expect(window.getByRole('alert')).toHaveText('This is not a mail address.');
    await field(mail, 'Address').fill('press@tidewater.example');
    await field(mail, 'Replies go to').fill('robin.okafor@tidewater.example');
    await window.getByRole('textbox', { name: 'Signature' }).click();
    await mail.keyboard.type('Press office ');
    // There is no shortcut of ours in a form: these are the keys of the browser.
    await mail.keyboard.press('Control+b');
    await mail.keyboard.type('open');
    await mail.keyboard.press('Control+b');
    await mail.keyboard.type(' until five');
    await toggle(mail, 'Use it unless I choose another').check();
    await button(mail, 'Save').click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    const [first] = await calls(mail, 'identities.save');
    expect(first).toMatchObject({ id: 0, account_id: 2, email: 'press@tidewater.example', reply_to: 'robin.okafor@tidewater.example', is_default: true });
    expect(String(first!.signature_html).replaceAll('\u200b', '').replaceAll('&nbsp;', ' ')).toContain('Press office <b>open</b> until five');
    const line = card(mail, 'Tidewater').getByRole('listitem').filter({ hasText: 'press@tidewater.example' });
    await expect(line).toContainText('Default');

    await button(mail, 'Remove press@tidewater.example').click();
    await expect(line).toHaveCount(0);
    // Not to the top of the window: whoever uses the keyboard goes on here.
    await expect.poll(() => mail.evaluate(() => document.activeElement?.closest('article') !== null)).toBe(true);
    await button(mail, 'Undo').click();
    await expect(line).toBeVisible();
    // Under its old number, because drafts know it by that.
    const [gone] = await calls<{ identity_id: number }>(mail, 'identities.delete');
    expect((await calls(mail, 'identities.save'))[1]).toMatchObject({ id: gone!.identity_id, email: 'press@tidewater.example', signature_html: first!.signature_html });
  });

  test('the automatic reply says when it is active, and why there is none', async ({ mail }) => {
    await details(mail);
    await expect(card(mail, 'Tidewater')).toContainText('Off. Nobody gets an automatic reply.');
    await button(mail, 'Set up').click();
    const window = dialog(mail, 'Automatic reply from Tidewater');
    await expect(window.getByRole('status')).toHaveText('On now, until you switch it off.');
    await mail.getByLabel('First day').fill('2031-07-04');
    await toggle(mail, /^End after a certain day/).check();
    await expect(mail.getByLabel('Last day')).toHaveValue('2031-07-11');
    await mail.getByLabel('Last day').fill('2031-07-01');
    await expect(window.getByRole('alert')).toHaveText('The last day is before the first.');
    await mail.getByLabel('Last day').fill('2031-07-18');
    await expect(window.getByRole('status')).toHaveText(/^Starts on Friday,? 4 July 2031 and ends after Friday,? 18 July 2031\.$/);
    await button(mail, 'Save').click();
    await expect(window.getByRole('alert')).toHaveText('Write what people should know.');
    await field(mail, 'Message').fill('Back on Monday the 21st.');
    await fail(mail, 'accounts.set_vacation', { kind: 'network', message: 'The server cannot be reached.' });
    await button(mail, 'Save').click();
    await expect(window).toContainText('The server cannot be reached.');
    await button(mail, 'Save').click();
    await expect(mail.getByRole('dialog')).toHaveCount(0);
    const day = (iso: string) => new Date(iso).getTime() / 1000;
    const last = (await calls<{ vacation: { from: number; until: number } }>(mail, 'accounts.set_vacation')).at(-1)!.vacation;
    expect(last).toMatchObject({ enabled: true, message: 'Back on Monday the 21st.', from: day('2031-07-04T00:00:00+01:00') });
    expect(last.until).toBeGreaterThanOrEqual(day('2031-07-18T23:59:00+01:00'));
    expect(last.until).toBeLessThanOrEqual(day('2031-07-19T00:00:00+01:00'));
    await expect(card(mail, 'Tidewater')).toContainText('18 July 2031');

    await button(mail, 'Details of Personal').click();
    await expect(card(mail, 'Personal')).toContainText('with IMAP it needs ManageSieve for that');
    await button(mail, 'Set up ManageSieve').click();
    await expect(dialog(mail, 'Servers of Personal')).toBeVisible();
  });

  test('removing one says what is lost, and what is not', async ({ mail }) => {
    await details(mail);
    await button(mail, 'Remove…').click();
    const window = dialog(mail, 'Remove Tidewater?');
    await expect(window).toContainText('exists only on this computer and would be lost for good');
    await expect(window).toContainText('Nothing changes on the server');
    await button(mail, 'Cancel').click();
    await expect(button(mail, 'Remove…')).toBeFocused();
    expect(await calls(mail, 'accounts.remove')).toEqual([]);
    await button(mail, 'Remove…').click();
    await window.getByRole('button', { name: /^Remove, and lose/ }).click();
    await expect(mail.getByText('Tidewater removed')).toBeVisible();
    await expect(mail.getByRole('article')).toHaveCount(1);
    expect(await calls(mail, 'accounts.remove')).toEqual([{ account_id: 2 }]);
  });

  test('are put into another order with the keyboard and with the mouse', async ({ mail }) => {
    await open(mail, accounts);
    const names = () => mail.getByRole('article').getByRole('heading').allTextContents();
    await expect.poll(names).toEqual(['Personal', 'Tidewater']);
    await button(mail, 'Move Personal, 1 of 2').press('ArrowDown');
    await expect.poll(names).toEqual(['Tidewater', 'Personal']);
    await expect(button(mail, 'Move Personal, 2 of 2')).toBeFocused();
    await expect(mail.getByRole('navigation', { name: 'Mailboxes' }).getByRole('button', { name: /^(Personal|Tidewater)$/ })).toHaveText(['Tidewater', 'Personal']);

    const from = (await button(mail, 'Move Personal, 2 of 2').boundingBox())!;
    const to = (await button(mail, 'Move Tidewater, 1 of 2').boundingBox())!;
    await mail.mouse.move(from.x + 8, from.y + 8);
    await mail.mouse.down();
    await mail.mouse.move(from.x + 8, to.y - 8, { steps: 10 });
    await mail.mouse.up();
    await expect.poll(names).toEqual(['Personal', 'Tidewater']);
    // An order that cannot be saved is not shown as if it were.
    await fail(mail, 'accounts.reorder', network);
    await button(mail, 'Move Personal, 1 of 2').press('ArrowDown');
    await expect(mail.getByText('There is no connection.')).toBeVisible();
    await expect.poll(names).toEqual(['Personal', 'Tidewater']);
    expect(await calls(mail, 'accounts.reorder')).toEqual([{ account_ids: [2, 1] }, { account_ids: [1, 2] }, { account_ids: [2, 1] }]);
  });

  test('switched off, renamed and recoloured at once, or not at all', async ({ mail }) => {
    await details(mail);
    await fail(mail, 'accounts.update', network);
    await toggle(mail, 'Use Tidewater').click();
    await expect(mail.getByText('There is no connection.')).toBeVisible();
    await expect(toggle(mail, 'Use Tidewater')).toBeChecked();
    await toggle(mail, 'Use Tidewater').click();
    await expect(card(mail, 'Tidewater')).toContainText('Off. Its mail is neither shown nor updated.');
    await expect(mail.getByRole('navigation', { name: 'Mailboxes' }).getByText('Tidewater')).toHaveCount(0);

    await field(mail, 'Name').fill('Work');
    await field(mail, 'Name').press('Enter');
    await expect(card(mail, 'Work')).toBeVisible();
    await field(mail, 'Name').fill(' ');
    await field(mail, 'Name').blur();
    // It has to be called something.
    await expect(field(mail, 'Name')).toHaveValue('robin.okafor@tidewater.example');
    await mail.getByTitle('Red').click();
    await expect.poll(async () => (await calls(mail, 'accounts.update')).at(-1)).toMatchObject({ account_id: 2, color: expect.stringMatching(/^#[0-9a-f]{6}$/i) });
  });

  test('all mail can be saved as files', async ({ mail }) => {
    await details(mail);
    await button(mail, 'Export all mail').click();
    expect(await calls(mail, 'mailboxes.export')).toEqual([]);
    await mail.evaluate(() => window.demo.choose('/home/robin/Backup'));
    await button(mail, 'Export all mail').click();
    await expect(mail.getByText(/Exported all mail of Tidewater to \d+ files/)).toBeVisible();
    expect(await calls(mail, 'mailboxes.export')).toEqual([{ account_id: 2, mailbox_id: null, path: '/home/robin/Backup' }]);
  });

  test('an export says how far it is, goes on when the page is left, and can be stopped', async ({ mail }) => {
    await details(mail);
    await mail.evaluate(() => { window.demo.fail('mailboxes.export', { kind: 'cancelled', message: 'The export was stopped' }); window.demo.hold('mailboxes.export'); window.demo.choose('/home/robin/Backup'); });
    await button(mail, 'Export all mail').click();
    const here = card(mail, 'Tidewater').getByRole('progressbar', { name: 'Exporting all mail of Tidewater' });
    await expect(here).toBeVisible();
    // Before the engine has counted, there is nothing to say about how far it is.
    await expect(here).not.toHaveAttribute('aria-valuenow');
    await mail.evaluate(() => window.demo.emit({ type: 'export_progress', done: 1200, total: 4800, waits: null }));
    await expect(here).toHaveAttribute('aria-valuenow', '25');
    await expect(card(mail, 'Tidewater')).toContainText('Exporting all mail of Tidewater: 1,200 of 4,800 messages');
    // One at a time.
    await button(mail, 'Details of Personal').click();
    await expect(button(mail, 'Export all mail')).toBeDisabled();
    await expect(card(mail, 'Personal')).toContainText('Another export is running');

    await button(mail, 'Back to mail').click();
    const toast = mail.locator('.toast');
    await expect(toast).toHaveText(/Exporting all mail of Tidewater: 1,200 of 4,800/);
    await expect(toast.getByRole('progressbar')).toHaveAttribute('aria-valuenow', '25');
    // Whoever looks at a number that does not move wants to know why.
    const stands = (until: number | null) => mail.evaluate((until) => window.demo.emit({ type: 'export_progress', done: 1200, total: 4800, waits: { why: { kind: 'rate_limited', message: 'The mail server takes no more mail for now' }, until } }), until);
    await stands(null);
    await expect(toast).toContainText('The mail server takes no more mail for now. It goes on by itself.');
    await stands(new Date(2027, 0, 5, 22, 0).getTime() / 1000);
    await expect(toast).toContainText(/takes no more mail for now\. It goes on at (10:00.PM|22:00)\./);
    await mail.evaluate(() => window.demo.emit({ type: 'export_progress', done: 1201, total: 4800, waits: null }));
    await expect(toast).not.toContainText('It goes on');
    await toast.getByRole('button', { name: 'Cancel' }).click();
    expect(await calls(mail, 'mailboxes.cancel_export')).toHaveLength(1);
    await mail.evaluate(() => window.demo.release('mailboxes.export'));
    await expect(toast).toHaveText(/^Export stopped\. Files that were complete have been kept\./);
  });

  test('without any, the page leads to the first', async ({ mail }) => {
    await open(mail, '?still&empty#/settings/accounts');
    await mail.getByRole('main').getByRole('button', { name: 'Add account' }).click();
    expect(mail.url()).toContain('#/add-account');
  });

  test('can be changed with the keyboard alone', async ({ mail }) => {
    await open(mail, accounts);
    await button(mail, 'Details of Tidewater').focus();
    await mail.keyboard.press('Enter');
    await mail.keyboard.press('Tab');
    await expect(field(mail, 'Name')).toBeFocused();
    await mail.keyboard.press('Tab');
    // The colours are one stop.
    await mail.keyboard.press('Tab');
    await expect(button(mail, 'Change password')).toBeFocused();
    await mail.keyboard.press('Tab');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail, 'Servers of Tidewater').getByRole('textbox', { name: 'Server' }).first()).toBeFocused();
    await mail.keyboard.press('Escape');
    await expect(button(mail, 'Edit servers')).toBeFocused();
  });
});

test.describe('writing', () => {
  const writing = '?still#/settings/compose';

  test('takes effect at once, and goes back if it cannot be saved', async ({ mail }) => {
    await open(mail, writing);
    await toggle(mail, /^Reply to all/).check();
    await expect.poll(async () => (await saved(mail)).at(-1)?.default_reply_all).toBe(true);
    await mail.getByLabel('Time to undo sending').selectOption({ label: '30 seconds' });
    await expect.poll(async () => (await saved(mail)).at(-1)?.undo_send_secs).toBe(30);
    await fail(mail, 'settings.set', network);
    await toggle(mail, /^Write without formatting/).click();
    await expect(mail.getByText('There is no connection.')).toBeVisible();
    await expect(toggle(mail, /^Write without formatting/)).not.toBeChecked();
    await expect(toggle(mail, /^Reply to all/)).toBeChecked();
  });

  test('an account for new messages can be chosen', async ({ mail }) => {
    await open(mail, writing);
    await mail.getByLabel('Send new messages from').selectOption({ label: 'Tidewater (robin.okafor@tidewater.example)' });
    await expect.poll(async () => (await saved(mail)).at(-1)?.default_account).toBe(2);
  });

  test('templates are written, used, and deleted without fear', async ({ mail }) => {
    await open(mail, writing);
    const list = mail.getByRole('region', { name: 'Templates' }).getByRole('listitem');
    await expect(list.first()).toBeVisible();
    const before = await list.count();
    await button(mail, 'New template').click();
    await expect(field(mail, 'Name')).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toHaveText('Give it a name.');
    await mail.keyboard.type('Proof received');
    await field(mail, 'Subject').fill('Your proof');
    await dialog(mail).getByRole('textbox', { name: 'Text' }).click();
    await mail.keyboard.type('It has arrived safely.');
    await button(mail, 'Save').click();
    await expect(list.filter({ hasText: 'Proof received' })).toContainText('Your proof – It has arrived safely.');

    await button(mail, 'New template').click();
    await expect(field(mail, 'Name')).toBeFocused();
    await mail.keyboard.type('proof RECEIVED');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByRole('alert')).toHaveText('Another template has this name.');
    await mail.keyboard.press('Escape');
    await dialog(mail, 'Discard your changes?').getByRole('button', { name: 'Discard' }).click();

    await button(mail, 'Delete Proof received').click();
    await expect(list).toHaveCount(before);
    await button(mail, 'Undo').click();
    await expect(list.filter({ hasText: 'Proof received' })).toContainText('It has arrived safely.');
    await fail(mail, 'templates.delete', network);
    await button(mail, 'Delete Proof received').click();
    await expect(mail.getByText('There is no connection.')).toBeVisible();
    await expect(list).toHaveCount(before + 1);

    // Opened and closed without a change, it does not ask.
    await button(mail, /^Edit Proof received/).click();
    await expect(dialog(mail, 'Edit template').getByRole('textbox', { name: 'Text' })).toContainText('It has arrived safely.');
    await mail.keyboard.press('Escape');
    await expect(mail.getByRole('dialog')).toHaveCount(0);
  });
});

test('less offline mail can be taken back before anything is gone', async ({ mail }) => {
  await open(mail, '?still#/settings/general');
  const kept = mail.getByLabel('Keep for offline use');
  await kept.selectOption({ label: 'Everything' });
  await expect.poll(async () => (await saved(mail)).at(-1)?.offline_days).toBe(0);
  await expect(mail.locator('.toast')).toHaveCount(0);
  await kept.selectOption({ label: 'The last 30 days' });
  await expect(mail.getByText('The text of older mail will be removed from this computer')).toBeVisible();
  await button(mail, 'Undo').click();
  await expect(mail.getByText('Older mail stays on this computer')).toBeVisible();
  await expect(kept.locator('option:checked')).toHaveText('Everything');
  expect((await saved(mail)).at(-1)?.offline_days).toBe(0);
});

test.describe('notifications', () => {
  const notifications = '?still#/settings/notifications';
  const times = async (page: Page) => (await saved(page)).map((s) => [s.quiet_from, s.quiet_until]);

  test('offers only what matters for the choice', async ({ mail }) => {
    await open(mail, notifications);
    await expect(toggle(mail, /^Show the sender and the subject/)).toBeVisible();
    await mail.getByRole('radio', { name: 'Nothing' }).check();
    await expect(toggle(mail, /^Show the sender and the subject/)).toHaveCount(0);
    await expect(mail.getByRole('heading', { name: 'Quiet hours' })).toHaveCount(0);
    await expect.poll(async () => (await saved(mail)).at(-1)?.notifications).toBe('off');
    await fail(mail, 'settings.set', network);
    await mail.getByRole('radio', { name: 'New mail in Primary' }).click();
    await expect(mail.getByText('There is no connection.')).toBeVisible();
    await expect(mail.getByRole('radio', { name: 'Nothing' })).toBeChecked();
  });

  test('a time that is being typed stays when the engine sends all settings again', async ({ mail }) => {
    await open(mail, notifications);
    await toggle(mail, 'No notifications at certain times').check();
    await mail.getByLabel('From').fill('21:45');
    await mail.evaluate(() => window.demo.stored({ settings: { notification_sound: true } }));
    await expect(toggle(mail, 'Play a sound')).toBeChecked();
    await expect(mail.getByLabel('From')).toHaveValue('21:45');
  });

  test('quiet hours are said in words and saved when the time is complete', async ({ mail }) => {
    await open(mail, notifications);
    await toggle(mail, 'No notifications at certain times').check();
    await expect.poll(() => times(mail)).toEqual([[1320, 420]]);
    await expect(mail.getByLabel('From')).toHaveValue('22:00');
    await expect(mail.getByRole('region', { name: 'Quiet hours' }).getByRole('status')).toContainText('from 22:00 until 7:00 the next day');
    await mail.getByLabel('From').fill('23:30');
    await expect.poll(() => times(mail)).toEqual([[1320, 420], [1410, 420]]);
    await expect(mail.getByRole('region', { name: 'Quiet hours' }).getByRole('status')).toContainText('23:30');

    await mail.getByLabel('Until').fill('23:30');
    await expect(mail.getByRole('alert')).toHaveText('Start and end are the same.');
    await mail.getByLabel('Until').fill('');
    await expect(mail.getByRole('alert')).toHaveText('Enter a time, for example 07:00.');
    await mail.getByLabel('Until').blur();
    expect(await times(mail)).toHaveLength(2);

    await mail.getByLabel('Until').fill('06:15');
    await expect.poll(() => times(mail)).toHaveLength(3);
    await fail(mail, 'settings.set', network);
    await mail.getByLabel('Until').fill('05:00');
    await expect(mail.getByText('There is no connection.')).toBeVisible();
    await expect(mail.getByLabel('Until')).toHaveValue('06:15');

    // Off and on again brings the same times back.
    await toggle(mail, 'No notifications at certain times').uncheck();
    await expect(mail.getByLabel('From')).toHaveCount(0);
    await toggle(mail, 'No notifications at certain times').check();
    await expect(mail.getByLabel('From')).toHaveValue('23:30');
    await expect(mail.getByLabel('Until')).toHaveValue('06:15');
  });

  test('says what a locked store shows, and leads there', async ({ mail }) => {
    await open(mail, notifications);
    await expect(mail.getByText('With a passphrase, Postrider can be locked.')).toBeVisible();
    await button(mail, 'Set a passphrase').click();
    await expect(mail.getByRole('heading', { name: 'Security and privacy', level: 1 })).toBeVisible();
  });
});

test.describe('keyboard', () => {
  const keyboard = '?still#/settings/shortcuts';

  test('finds commands by name and by key', async ({ mail }) => {
    await open(mail, keyboard);
    const find = mail.getByRole('searchbox', { name: 'Find a shortcut' });
    await find.fill('archive');
    await expect(mail.getByRole('main').getByRole('term').filter({ hasText: /^Archive$/ })).toBeVisible();
    await expect(mail.getByRole('main').getByRole('term').filter({ hasText: 'Compose' })).toHaveCount(0);
    await find.fill('e');
    await expect(mail.getByRole('region', { name: 'The key E' }).getByRole('term')).toHaveText(['Archive']);
    await find.fill('quite something else');
    await expect(mail.getByText('There is no command for “quite something else”.')).toBeVisible();
    await find.press('Escape');
    await expect(find).toHaveValue('');
    expect(mail.url()).toContain('settings/shortcuts');
  });

  test('single keys can be switched off, the others go on working', async ({ mail }) => {
    await open(mail, keyboard);
    await toggle(mail, /^Shortcuts with a single key/).uncheck();
    await expect.poll(async () => (await saved(mail)).at(-1)?.keyboard_shortcuts).toBe(false);
    await expect(mail.getByRole('main').getByText('(switched off)').first()).toBeAttached();
    await button(mail, 'Back to mail').click();
    await expect(row(mail, 'Harbour chart, second proof')).toBeVisible();
    await mail.keyboard.press('j');
    await mail.keyboard.press('e');
    await mail.keyboard.press('c');
    await expect(mail.getByText('Archived')).toHaveCount(0);
    expect(await calls(mail, 'compose.start')).toEqual([]);
    await mail.keyboard.press('ControlOrMeta+k');
    await expect(mail.getByRole('dialog').getByRole('combobox').or(mail.getByRole('dialog').getByRole('textbox')).first()).toBeFocused();
  });
});

test.describe('about', () => {
  const about = '?still#/settings/about';

  test('tells how things are, and copies it without a name', async ({ mail, context }) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await open(mail, about);
    await expect(mail.getByText(/^Version \d+\.\d+\.\d+/)).toBeVisible();
    await expect(mail.getByRole('region', { name: 'Tidewater' })).toContainText('Connected, encrypted with TLS 1.3');
    await expect(mail.getByRole('region', { name: 'Tidewater' })).toContainText('automatic replies');
    await mail.evaluate(() => window.demo.status({ state: 'error', error: { kind: 'auth', message: 'robin.okafor@tidewater.example was refused.', server: 'incoming' } }, 2));
    await button(mail, 'Copy').click();
    await expect(mail.getByText('Diagnostics copied')).toBeVisible();
    const text = await mail.evaluate(() => navigator.clipboard.readText());
    expect(text).toContain('Account 2: IMAP');
    expect(text).toContain('Problem: auth, incoming server');
    expect(text).not.toMatch(/@|\.example|okafor|robin|tidewater|personal/i);
    await mail.getByText('What “Copy” copies').click();
    await expect(mail.locator('details pre')).toHaveText(text, { useInnerText: true });
  });

  test('says so if it cannot find out', async ({ mail }) => {
    await fail(mail, 'app.diagnostics', { kind: 'internal', message: 'The engine does not answer.' });
    await mail.evaluate(() => { location.hash = '#/settings/about'; });
    await expect(mail.getByText('The engine does not answer.')).toBeVisible();
    await button(mail, 'Try again').click();
    await expect(mail.getByRole('region', { name: 'Personal' })).toBeVisible();
  });

  test('shows the licence of every part, and where it comes from', async ({ mail }) => {
    await open(mail, about);
    await button(mail, 'Licences of the parts by others').click();
    await expect(mail.getByRole('searchbox', { name: 'Find a package' })).toBeFocused();
    await mail.keyboard.type('svelte');
    await expect(dialog(mail).getByRole('listitem')).toHaveCount(1);
    await mail.keyboard.press('Tab');
    await mail.keyboard.press('Enter');
    await expect(dialog(mail).getByText('Permission is hereby granted, free of charge')).toBeVisible();
    await button(mail, 'Source code').click();
    await expect.poll(() => calls(mail, 'app.open_url')).toMatchObject([{ url: expect.stringMatching(/^https:\/\/www\.npmjs\.com\/package\/svelte\/v\/5/), text: null, confirmed: false }]);
    await mail.keyboard.press('Escape');
    await expect(button(mail, 'Licences of the parts by others')).toBeFocused();
  });
});

test.describe('a small window', () => {
  test.use({ viewport: { width: 760, height: 620 } });

  /** Whether something lies on top of an element, or it is scrolled out of sight. */
  const covered = (target: Locator) => target.evaluate((e) => {
    const r = e.getBoundingClientRect();
    return [r.top + 2, r.bottom - 2].some((y) => !e.contains(document.elementFromPoint(r.left + r.width / 2, y)));
  });
  async function servers(page: Page): Promise<void> {
    await open(page, '?still#/settings/accounts');
    await button(page, 'Details of Tidewater').click();
    await button(page, 'Edit servers').click();
    await expect(field(page, 'Server').first()).toBeFocused();
  }

  test('what has the focus is never behind the buttons of a long form', async ({ mail }) => {
    await servers(mail);
    const focused = mail.locator('form :focus');
    let stops = 0;
    for (; stops < 40 && (await focused.count()) > 0; stops++) {
      expect(await covered(focused), `stop ${stops + 1}: ${await focused.ariaSnapshot()}`).toBe(false);
      await mail.keyboard.press('Tab');
    }
    // Three servers with five fields each, and what is around them.
    expect(stops).toBeGreaterThan(15);
    expect(stops).toBeLessThan(40);
  });

  test('what is wrong is in sight, wherever it is said', async ({ mail }) => {
    await servers(mail);
    await field(mail, 'User name').last().fill('');
    await mail.keyboard.press('Enter');
    await expect(field(mail, 'User name').last()).toBeFocused();
    expect(await covered(mail.getByText('Enter the user name.'))).toBe(false);
    // What belongs to no field is said above the buttons, and here the focus is far above that.
    await field(mail, 'User name').last().fill('robin.okafor@tidewater.example');
    await field(mail, 'Port').first().fill('1993');
    await mail.getByLabel('Password', { exact: true }).fill('demo');
    await fail(mail, 'accounts.update', { kind: 'internal', message: 'The disk is full.' });
    await field(mail, 'Port').first().press('Enter');
    await expect(mail.getByRole('alert')).toContainText('The disk is full.');
    await expect.poll(() => covered(mail.getByRole('alert'))).toBe(false);
  });
});

for (const [tab, title] of [['accounts', 'Accounts'], ['compose', 'Writing'], ['notifications', 'Notifications'], ['shortcuts', 'Keyboard'], ['about', 'About']] as const) {
  test(`“${title}” fits into a narrow window, and everything in it has a name`, async ({ mail }) => {
    await mail.setViewportSize({ width: 720, height: 620 });
    await open(mail, `?still#/settings/${tab}`);
    await expect(mail.getByRole('heading', { name: title, level: 1 })).toBeVisible();
    if (tab === 'accounts') await button(mail, 'Details of Tidewater').click();
    if (tab === 'notifications') await toggle(mail, 'No notifications at certain times').check();
    const main = mail.getByRole('main');
    // The heading is there before the page is.
    await expect(main.getByRole('region').or(main.getByRole('article')).first()).toBeVisible();
    expect(await main.ariaSnapshot()).not.toMatch(/- (button|textbox|searchbox|combobox|switch|checkbox|radio|link)\b(?! ")/);
    expect(await main.locator('.page').evaluate((e) => e.scrollWidth - e.clientWidth)).toBe(0);
  });
}
