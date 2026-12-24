// Proton Mail through the program that it needs on this computer, and choosing the servers without any search.
// `window.demo.bridge` starts, closes and changes that program.
import type { AddAccountReq, Discovery, FindBridgeReq, OpenUrlReq, ServerConfig, TlsMode, TrustCertificateReq } from '../src/lib/ipc/api.gen';
import { expect, open, test } from './demo';
import type { Page } from '@playwright/test';

const heading = (page: Page, name: string | RegExp) => page.getByRole('heading', { level: 1, name });
const button = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: typeof name === 'string' });
const address = (page: Page) => page.getByLabel('Email address');
const password = (page: Page) => page.getByLabel('Password from Bridge');
const part = (page: Page, name: 'Receiving mail' | 'Sending mail') => page.getByRole('region', { name });
const asked = <T>(page: Page, method: string) => page.evaluate((m) => window.demo.calls.filter((c) => c.method === m).map((c) => c.params), method) as Promise<T[]>;
const methods = (page: Page) => page.evaluate(() => window.demo.calls.map((c) => c.method).filter((m) => m === 'accounts.trust_certificate' || m === 'accounts.add'));

const PROTON = /^Proton Mail \(with Bridge\)/;
const BY_HAND = /^Choose the servers yourself/;
const me = 'robin@proton.me';
const running = 'Proton Mail Bridge is running on this computer.';
const missing = 'Proton Mail Bridge is not running on this computer.';
const server = (port: number, username = me, tls: TlsMode = 'start_tls', host = '127.0.0.1'): ServerConfig => ({ host, port, tls, username, auth: 'auto' });
const through = (imap: number, smtp: number, username = me, tls: TlsMode = 'start_tls'): AddAccountReq['config'] =>
  ({ incoming: { protocol: 'imap', server: server(imap, username, tls) }, outgoing: { protocol: 'smtp', server: server(smtp, username, tls) }, sieve: null, sign_in: { type: 'password' } });
/** Longer than the page waits before it looks again. */
const soon = { timeout: 15_000 };

test('Bridge is running: an address and a password are enough', async ({ mail }) => {
  await open(mail, '?empty&still');
  await button(mail, PROTON).click();
  await expect(mail.getByText(running)).toBeVisible();
  await expect(address(mail)).toBeFocused();
  await expect(mail.getByRole('textbox')).toHaveCount(2);
  await expect(mail.getByText('In Bridge, choose your account: it is under “Mailbox details”.')).toBeVisible();

  // What is accepted along the way stands there before it happens.
  await expect(mail.getByText('Postrider accepts exactly this one, and only on this computer.')).toBeVisible();
  await button(mail, 'Details').click();
  await expect(mail.getByRole('definition').filter({ hasText: 'A8:1F:03:D6' })).toBeVisible();
  await expect(mail.getByRole('definition').filter({ hasText: '127.0.0.1, port 1025, STARTTLS' })).toBeVisible();
  expect(await methods(mail)).toEqual([]);

  await address(mail).fill(me);
  await password(mail).fill('x5Zq-0bTzz1mDkSe9rQpGw');
  await button(mail, 'Sign in').click();
  await expect(heading(mail, `${me} is set up`)).toBeVisible();
  expect(await methods(mail)).toEqual(['accounts.trust_certificate', 'accounts.add']);
  expect(await asked<TrustCertificateReq>(mail, 'accounts.trust_certificate')).toMatchObject([{ host: '127.0.0.1', port: 1143, trusted: true }]);
  expect(await asked<AddAccountReq>(mail, 'accounts.add')).toMatchObject([{ email: me, password: 'x5Zq-0bTzz1mDkSe9rQpGw', config: through(1143, 1025) }]);
});

test('a typed address of Proton leads there, and back', async ({ mail }) => {
  await open(mail, '?empty&still');
  await address(mail).fill(me);
  await mail.keyboard.press('Enter');
  await expect(heading(mail, 'Set up Proton Mail')).toBeVisible();
  await expect(address(mail)).toHaveValue(me);
  await expect(password(mail)).toBeFocused();
  await mail.keyboard.press('Escape');
  await expect(heading(mail, 'Welcome to Postrider')).toBeVisible();
  await expect(address(mail)).toHaveValue(me);
  await mail.keyboard.press('Enter');
  await expect(password(mail)).toBeFocused();
  await mail.keyboard.type('x5Zq');
  await mail.keyboard.press('Enter');
  await expect(heading(mail, `${me} is set up`)).toBeVisible();
});

test('so does a domain of one’s own whose mail is at Proton', async ({ mail }) => {
  const own = 'robin@okafor.example';
  await open(mail, '?empty&still');
  const found: Discovery = { provider: 'Proton Mail', candidates: [{ config: through(1143, 1025, own), label: 'IMAP · 127.0.0.1', source: 'dns', needs_client_id: false, hint: null, help_url: null, unverified_hosts: [] }] };
  await mail.evaluate((d) => window.demo.answer('accounts.discover', d), found);
  await address(mail).fill(own);
  await mail.keyboard.press('Enter');
  await expect(heading(mail, 'Set up Proton Mail')).toBeVisible();
  await expect(password(mail)).toBeFocused();
  await mail.keyboard.type('x5Zq');
  await mail.keyboard.press('Enter');
  await expect(heading(mail, `${own} is set up`)).toBeVisible();
  expect(await asked<AddAccountReq>(mail, 'accounts.add')).toMatchObject([{ email: own, config: through(1143, 1025, own) }]);
});

test('Bridge is not running: the page says so, and goes on by itself when it is started', async ({ mail }) => {
  await open(mail, '?empty&still');
  await mail.evaluate(() => window.demo.bridge({ running: false }));
  await address(mail).fill(me);
  await button(mail, PROTON).click();
  await expect(mail.getByText(missing)).toBeVisible();
  await expect(password(mail)).toHaveCount(0);
  await button(mail, 'Get Proton Mail Bridge').click();
  await expect.poll(() => asked<OpenUrlReq>(mail, 'app.open_url')).toMatchObject([{ url: 'https://proton.me/mail/bridge' }]);
  const looked = async () => (await asked(mail, 'accounts.find_bridge')).length;
  const before = await looked();
  await button(mail, 'Look again').click();
  await expect.poll(looked).toBeGreaterThan(before);
  await expect(mail.getByText(missing)).toBeVisible();

  await mail.evaluate(() => window.demo.bridge({ running: true }));
  await expect(mail.getByText(running)).toBeVisible(soon);
  await expect(password(mail)).toBeFocused();
  // From now on nobody asks any more.
  const after = await looked();
  await mail.waitForTimeout(3500);
  expect(await looked()).toBe(after);

  // It is closed at the wrong moment, and started again.
  await mail.evaluate(() => window.demo.bridge({ running: false }));
  await mail.keyboard.type('x5Zq');
  await mail.keyboard.press('Enter');
  await expect(mail.getByText(missing)).toBeVisible();
  await mail.evaluate(() => window.demo.bridge({ running: true }));
  await expect(password(mail)).toHaveValue('x5Zq', soon);
  await button(mail, 'Sign in').click();
  await expect(heading(mail, `${me} is set up`)).toBeVisible();
});

test('a wrong password is about the one that Bridge shows', async ({ mail }) => {
  await open(mail, '?empty&still');
  await address(mail).fill(me);
  await button(mail, PROTON).click();
  await password(mail).fill('wrong');
  await mail.keyboard.press('Enter');
  await expect(mail.getByText('Proton Mail Bridge did not accept this password.')).toBeVisible();
  await expect(mail.getByText('Copy the one that Bridge shows for this address, under “Mailbox details”.')).toBeVisible();
  await expect(password(mail)).toBeFocused();
  await mail.keyboard.type('right');
  await mail.keyboard.press('Enter');
  await expect(heading(mail, `${me} is set up`)).toBeVisible();
  // One yes is enough.
  expect(await asked(mail, 'accounts.trust_certificate')).toHaveLength(1);
});

test('other ports are found nearby, or can be typed', async ({ mail }) => {
  await open(mail, '?empty&still');
  await mail.evaluate(() => window.demo.bridge({ imap: 2143, smtp: 2025, tls: 'implicit' }));
  await address(mail).fill(me);
  await button(mail, PROTON).click();
  await expect(mail.getByText(missing)).toBeVisible();
  await button(mail, 'Bridge uses other ports').click();
  await expect(mail.getByLabel('IMAP port')).toBeFocused();
  await mail.keyboard.type('214399');
  await expect(mail.getByText('A port is a number from 1 to 65535.')).toBeVisible();
  await mail.getByLabel('IMAP port').fill('2143');
  await mail.keyboard.press('Enter');
  // Only half of it.
  await expect(mail.getByText('Proton Mail Bridge is running, but its port for sending was not found.')).toBeVisible(soon);
  await mail.getByLabel('SMTP port').fill('2025');
  await mail.keyboard.press('Enter');
  await expect(mail.getByText(running)).toBeVisible(soon);
  await expect(password(mail)).toBeFocused();
  await mail.keyboard.type('x5Zq');
  await mail.keyboard.press('Enter');
  await expect(heading(mail, `${me} is set up`)).toBeVisible();
  expect((await asked<FindBridgeReq>(mail, 'accounts.find_bridge')).at(-1)).toEqual({ imap_port: 2143, smtp_port: 2025 });
  expect(await asked<AddAccountReq>(mail, 'accounts.add')).toMatchObject([{ config: through(2143, 2025, me, 'implicit') }]);

  // The next ones that were free when it was installed.
  await open(mail, '?empty&still');
  await mail.evaluate(() => window.demo.bridge({ imap: 1144, smtp: 1026 }));
  await button(mail, PROTON).click();
  await expect(mail.getByText(running)).toBeVisible();
});

test('another program has its port', async ({ mail }) => {
  await open(mail, '?empty&still');
  await mail.evaluate(() => window.demo.bridge({ running: false, other: 'DavMail' }));
  await button(mail, PROTON).click();
  await expect(mail.getByText('DavMail answers on port 1143, and not Proton Mail Bridge.')).toBeVisible();
  // Whoever wants that one has it in the form already.
  await button(mail, BY_HAND).click();
  await expect(part(mail, 'Receiving mail').getByLabel('Server', { exact: true })).toHaveValue('127.0.0.1');
  await expect(part(mail, 'Receiving mail').getByLabel('Port')).toHaveValue('1143');
  await expect(part(mail, 'Receiving mail').getByLabel('Encryption')).toHaveValue('none');
  await expect(part(mail, 'Sending mail').getByLabel('Port')).toHaveValue('1025');
});

test('another certificate than before is a question', async ({ mail }) => {
  await open(mail, '?still#/add-account');
  const begin = async (email: string) => {
    await address(mail).fill(email);
    await mail.keyboard.press('Enter');
    await password(mail).fill('x5Zq');
    await mail.keyboard.press('Enter');
  };
  await begin(me);
  await expect(heading(mail, `${me} is set up`)).toBeVisible();
  await button(mail, 'Add another account').click();
  await mail.evaluate(() => window.demo.bridge({ sha256: 'cd'.repeat(32) }));
  await begin('dana@proton.me');
  await expect(heading(mail, 'Proton Mail Bridge has a new certificate')).toBeVisible();
  await expect(mail.getByText('This is normal after you have installed Proton Mail Bridge again or reset it.')).toBeVisible();
  expect(await asked(mail, 'accounts.add')).toHaveLength(1);
  await button(mail, 'Accept the new certificate').click();
  await expect(heading(mail, 'dana@proton.me is set up')).toBeVisible();
});

test('Bridge is closed later: the account says so, and is well again when it runs', async ({ mail }) => {
  await open(mail, '?still#/add-account');
  await address(mail).fill(me);
  await mail.keyboard.press('Enter');
  await password(mail).fill('x5Zq');
  await mail.keyboard.press('Enter');
  await expect(heading(mail, `${me} is set up`)).toBeVisible();
  await button(mail, 'Open the inbox').click();
  await expect(mail).toHaveURL(/#\/u\/\d+\/inbox$/);
  const account = Number(/u\/(\d+)\//.exec(mail.url())![1]);
  const status = (state: 'offline' | 'idle', down: boolean) => mail.evaluate(([id, s, d]) => window.demo.status({ state: s, error: d ? { kind: 'network', message: '127.0.0.1 refused the connection on port 1143' } : null }, id), [account, state, down] as const);
  // What is left of the first download would overwrite it.
  await expect(mail.getByRole('status').filter({ hasText: 'Up to date' })).toBeVisible(soon);
  await status('offline', true);
  await expect(mail.getByText('Proton Mail Bridge is not running. Changes are sent later.')).toBeVisible();
  await mail.evaluate(() => { location.hash = '#/settings/accounts'; });
  await expect(mail.getByText('Proton Mail Bridge is not running. New mail comes as soon as you start it.')).toBeVisible();
  await status('idle', false);
  await expect(mail.getByText(/Proton Mail Bridge is not running/)).toHaveCount(0);
});

test.describe('choosing the servers from the first step', () => {
  const own = 'dana@tidewater.example';
  const config = { incoming: { protocol: 'imap', server: server(143, own, 'start_tls', 'imap.tidewater.example') }, outgoing: { protocol: 'smtp', server: server(465, own, 'implicit', 'smtp.tidewater.example') } };

  test('with the mouse', async ({ mail }) => {
    await open(mail, '?empty&still');
    await address(mail).fill(own);
    await button(mail, BY_HAND).click();
    await expect(heading(mail, 'Set up by hand')).toBeVisible();
    await expect(address(mail)).toHaveValue(own);
    const [incoming, outgoing] = [part(mail, 'Receiving mail'), part(mail, 'Sending mail')];
    await incoming.getByLabel('Server', { exact: true }).fill('imap.tidewater.example');
    await expect(incoming.getByLabel('Port')).toHaveValue('993');
    await incoming.getByLabel('Encryption').selectOption('STARTTLS');
    // The rest follows from it.
    await expect(incoming.getByLabel('Port')).toHaveValue('143');
    await expect(incoming.getByLabel('User name')).toHaveValue(own);
    await incoming.getByLabel('Password', { exact: true }).fill('open sesame');
    await expect(outgoing.getByLabel('Server', { exact: true })).toHaveValue('smtp.tidewater.example');
    await button(mail, 'Sign in').click();
    await expect(heading(mail, `${own} is set up`)).toBeVisible();
    expect(await asked(mail, 'accounts.discover')).toEqual([]);
    expect(await asked(mail, 'accounts.add')).toMatchObject([{ email: own, password: 'open sesame', config }]);
  });

  test('with the keyboard', async ({ mail }) => {
    const { keyboard } = mail;
    await open(mail, '?empty&still');
    await expect(address(mail)).toBeFocused();
    await keyboard.type(own);
    await keyboard.press('Tab');
    await expect(button(mail, 'Continue')).toBeFocused();
    await keyboard.press('Tab');
    await expect(button(mail, BY_HAND)).toBeFocused();
    await keyboard.press('Tab');
    await expect(button(mail, PROTON)).toBeFocused();
    await keyboard.press('Shift+Tab');
    await keyboard.press('Enter');
    const incoming = part(mail, 'Receiving mail');
    await expect(incoming.getByLabel('Server', { exact: true })).toBeFocused();
    await keyboard.type('imap.tidewater.example');
    await keyboard.press('Tab');
    await keyboard.press('Tab');
    await expect(incoming.getByLabel('Encryption')).toBeFocused();
    await keyboard.type('START');
    await expect(incoming.getByLabel('Encryption')).toHaveValue('start_tls');
    await incoming.getByLabel('Password', { exact: true }).focus();
    await keyboard.type('open sesame');
    await keyboard.press('Enter');
    await expect(heading(mail, `${own} is set up`)).toBeVisible();
    expect(await asked(mail, 'accounts.add')).toMatchObject([{ email: own, password: 'open sesame', config }]);
  });
});
