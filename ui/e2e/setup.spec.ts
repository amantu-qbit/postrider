// Adding accounts, on every way there is: what is asked, what goes to which server, and what happens if it fails.
import type { AccountConfig, AddAccountReq, Candidate, Discovery, OAuthStartReq, OpenUrlReq, ServerConfig, Settings, TlsMode, TrustCertificateReq } from '../src/lib/ipc/api.gen';
import { expect, open, test } from './demo';
import type { Page } from '@playwright/test';

/** The first start up to the end of the search. */
async function begin(page: Page, email: string): Promise<void> {
  await open(page, '?empty&still');
  await address(page).fill(email);
  await page.keyboard.press('Enter');
}
async function signIn(page: Page, password: string, label = 'Password'): Promise<void> {
  await page.getByLabel(label, { exact: true }).fill(password);
  await page.keyboard.press('Enter');
}
const address = (page: Page) => page.getByLabel('Email address');
const heading = (page: Page, name: string | RegExp) => page.getByRole('heading', { level: 1, name });
const button = (page: Page, name: string | RegExp) => page.getByRole('button', { name, exact: typeof name === 'string' });
/** A part of the form for setting up by hand. */
const part = (page: Page, name: 'Receiving mail' | 'Sending mail' | 'Filters on the server') => page.getByRole('region', { name });
/** What the interface asked the engine for, with the parameters. */
const asked = <T>(page: Page, method: string) => page.evaluate((m) => window.demo.calls.filter((c) => c.method === m).map((c) => c.params), method) as Promise<T[]>;
const added = async (page: Page) => (await asked<AddAccountReq>(page, 'accounts.add')).at(-1)!;
/** With `discover`, the search finds this instead of what the demo knows. */
async function find(page: Page, email: string, discovery: Discovery): Promise<void> {
  await open(page, '?empty&still');
  await page.evaluate((d) => window.demo.answer('accounts.discover', d), discovery);
  await address(page).fill(email);
  await page.keyboard.press('Enter');
}
const server = (host: string, port: number, username: string, tls: TlsMode = 'implicit'): ServerConfig => ({ host, port, tls, username, auth: 'auto' });
const candidate = (label: string, host: string, more: Partial<Candidate> = {}): Candidate => ({
  label, source: 'dns', needs_client_id: false, hint: null, help_url: null, unverified_hosts: [],
  config: { incoming: { protocol: 'imap', server: server(host, 993, 'robin') }, outgoing: { protocol: 'smtp', server: server(host, 465, 'robin') }, sieve: null, sign_in: { type: 'password' } }, ...more,
});

test.describe('the first start', () => {
  test('leads from the address to the inbox with the keyboard alone', async ({ mail }) => {
    const { keyboard } = mail;
    await open(mail, '?empty&still');
    await expect(heading(mail, 'Welcome to Postrider')).toBeVisible();
    // Nothing that could not do anything yet.
    await expect(button(mail, 'Compose')).toHaveCount(0);
    await expect(mail.getByRole('searchbox')).toHaveCount(0);

    await expect(address(mail)).toBeFocused();
    await keyboard.type('robin.okafor@harbour.example');
    await keyboard.press('Enter');
    await expect(mail.getByText('Looking up how to connect to harbour.example.')).toBeVisible();
    await expect(heading(mail, 'Sign in to harbour.example')).toBeVisible();
    await expect(mail.getByLabel('Password', { exact: true })).toBeFocused();
    await keyboard.type('a secret of mine');
    await keyboard.press('Enter');
    await expect(mail.getByText('Connecting to imap.harbour.example and smtp.harbour.example.')).toBeVisible();

    await expect(heading(mail, 'robin.okafor@harbour.example is set up')).toBeVisible();
    await expect(mail.getByLabel('Your name')).toBeFocused();
    await expect(mail.getByLabel('Your name')).toHaveValue('Robin Okafor');
    await keyboard.press('Tab');
    await expect(mail.getByRole('radio', { name: 'Green' })).toBeFocused();
    await keyboard.press('ArrowRight');
    await expect(mail.getByRole('radio', { name: 'Teal' })).toBeChecked();
    await keyboard.press('Enter');

    await expect(heading(mail, 'A few choices')).toBeVisible();
    await keyboard.press('Tab');
    await expect(mail.getByRole('radio', { name: 'When I ask' })).toBeFocused();
    await keyboard.press('ArrowRight');
    await keyboard.press('Tab');
    await expect(mail.getByRole('radio', { name: 'New mail in Primary' })).toBeFocused();
    await keyboard.press('Tab');
    await expect(mail.getByRole('radio', { name: 'System' })).toBeFocused();
    await keyboard.press('Tab');
    await expect(button(mail, 'Set a passphrase')).toBeFocused();
    await keyboard.press('Enter');
    await expect(mail.getByLabel('New passphrase')).toBeFocused();
    await keyboard.type('correct horse battery staple');
    await keyboard.press('Tab');
    await keyboard.press('Tab');
    await expect(mail.getByLabel('The same again')).toBeFocused();
    await keyboard.type('correct horse battery staple');
    await keyboard.press('Enter');
    await expect(mail.getByText('A passphrase protects your mail.')).toBeFocused();
    await keyboard.press('Tab');
    await expect(button(mail, 'Open the inbox')).toBeFocused();
    await keyboard.press('Enter');

    await expect(mail.getByRole('row').first()).toBeVisible();
    // The first download goes on without getting in the way.
    await expect(mail.getByText(/^Older mail: [\d,]+ of [\d,]+/)).toBeVisible();
    expect(mail.url()).toMatch(/#\/inbox$/);
    expect((await asked<Settings>(mail, 'settings.set')).at(-1)).toMatchObject({ onboarding_done: true, load_remote_images: 'contacts', notifications: 'primary' });
    // The name was right as it was proposed, and so it was already when the first letter could have been sent.
    expect(await added(mail)).toMatchObject({ display_name: 'Robin Okafor', color: null });
    expect(await asked(mail, 'identities.save')).toEqual([]);
    expect(await asked(mail, 'accounts.update')).toMatchObject([{ color: '#1f8a8a' }]);
    // Secrets were in the fields and in the requests, and are nowhere else.
    const left = await mail.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, location.href, document.documentElement.outerHTML]));
    expect(left).not.toContain('a secret of mine');
    expect(left).not.toContain('correct horse');
  });

  test('says whether nothing was found or nobody could be asked, and goes on from there', async ({ mail }) => {
    await begin(mail, 'robin@nothing.example');
    await expect(mail.getByText('No settings found for nothing.example.')).toBeVisible();
    await expect(address(mail)).toBeFocused();
    await expect(button(mail, 'Search again')).toBeVisible();
    await button(mail, 'Set up by hand').click();
    await expect(heading(mail, 'Set up by hand')).toBeVisible();
    await expect(address(mail)).toHaveValue('robin@nothing.example');
    await mail.keyboard.press('Escape');

    await address(mail).fill('robin@offline.example');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Postrider cannot look it up right now. Nobody who might know the settings could be reached.')).toBeVisible();
    await expect(button(mail, 'Set up by hand')).toBeVisible();
    // Some networks only have a way out through a proxy. It is set up right here, and then the search goes on.
    const looked = async () => (await asked(mail, 'accounts.discover')).length;
    const before = await looked();
    await button(mail, 'Proxy settings').click();
    const proxy = mail.getByRole('dialog', { name: 'Proxy' });
    await proxy.getByLabel('Server').fill('proxy.example:3128');
    await mail.keyboard.press('Enter');
    await expect(proxy).toHaveCount(0);
    await expect(mail.getByText('Looking up how to connect to offline.example.')).toBeVisible();
    await expect.poll(looked).toBe(before + 1);
    await expect(mail.getByText('Postrider cannot look it up right now.', { exact: false })).toBeVisible();
    // The next time the form has what is stored.
    await button(mail, 'Proxy settings').click();
    await expect(proxy.getByLabel('Server')).toHaveValue('proxy.example');
    await mail.keyboard.press('Escape');
    await expect(address(mail)).toHaveValue('robin@offline.example');

    await mail.evaluate(() => window.demo.fail('accounts.discover', { kind: 'timeout', message: 'The name servers did not answer in time' }));
    await address(mail).fill('robin@okafor.example');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('No answer came in time. The name servers did not answer in time.')).toBeVisible();
    await button(mail, 'Try again').click();
    await expect(heading(mail, 'Sign in to okafor.example')).toBeVisible();
  });

  test('asks about an address that is probably mistyped, and stops searching on request', async ({ mail }) => {
    await begin(mail, 'robin@gmial.com');
    await expect(mail.getByText('Did you mean robin@gmail.com?')).toBeVisible();
    await expect(address(mail)).toBeFocused();
    expect(await asked(mail, 'accounts.discover')).toEqual([]);
    await button(mail, 'Yes, use that').click();
    await expect(address(mail)).toHaveValue('robin@gmail.com');
    await expect(address(mail)).toBeDisabled();
    await mail.keyboard.press('Escape');
    await expect(address(mail)).toBeFocused();
    await expect(address(mail)).toHaveValue('robin@gmail.com');
    await address(mail).fill('robin');
    await mail.keyboard.press('Enter');
    await expect(mail.getByRole('alert')).toHaveText('Enter the whole address, like name@example.com.');
    await expect(address(mail)).toBeFocused();
    // At home and in offices there are names without an ending.
    await address(mail).fill('robin@nas');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('nas has no ending, like .com.')).toBeVisible();
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'Sign in to nas')).toBeVisible();
  });

  test('says it if a provider lets no program in, instead of trying again', async ({ mail }) => {
    await begin(mail, 'robin@tuta.com');
    await expect(mail.getByText('Tuta does not let other programs read or send its mail. Its mail can only be read on its own website')).toBeVisible();
    await expect(button(mail, 'Try again')).toHaveCount(0);
    await button(mail, 'Enter another address').click();
    await expect(address(mail)).toBeFocused();
    await mail.keyboard.type('robin@okafor.example');
    await expect(address(mail)).toHaveValue('robin@okafor.example');
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'Sign in to okafor.example')).toBeVisible();
  });

  test('sets a passphrase that was typed, even if the inbox is opened first', async ({ mail }) => {
    await begin(mail, 'robin@okafor.example');
    await signIn(mail, 'open sesame');
    await button(mail, 'Continue').click();
    await button(mail, 'Set a passphrase').click();
    // Escape closes this form and nothing else.
    await mail.keyboard.press('Escape');
    await expect(button(mail, 'Set a passphrase')).toBeFocused();
    await mail.keyboard.press('Enter');
    await mail.keyboard.type('correct horse battery staple');
    await mail.getByLabel('The same again').fill('correct horse battery stable');
    await button(mail, 'Open the inbox').click();
    await expect(mail.getByText('The two are not the same.')).toBeVisible();
    await expect(mail.getByLabel('The same again')).toBeFocused();
    await mail.getByLabel('The same again').fill('correct horse battery staple');
    await button(mail, 'Open the inbox').click();
    await expect(mail.getByRole('row').first()).toBeVisible();
    expect(await asked(mail, 'app.set_passphrase')).toEqual([{ current: null, new: 'correct horse battery staple' }]);
  });
});

test.describe('a password', () => {
  test('that is refused is explained next to its field, which is ready for another one', async ({ mail }) => {
    await begin(mail, 'robin@okafor.example');
    const field = mail.getByLabel('Password', { exact: true });
    await expect(field).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Enter the password.')).toBeVisible();
    await signIn(mail, 'wrong');
    await expect(mail.getByText('imap.okafor.example did not accept this password.')).toBeVisible();
    await expect(mail.getByText(/two-step verification, .* need an app password/)).toBeVisible();
    await expect(mail.getByText(/IMAP may be switched off/)).toBeVisible();
    const said = mail.getByText('[AUTHENTICATIONFAILED] Invalid credentials (Failure)');
    await expect(said).toBeHidden();
    await expect(field).toBeFocused();
    // What was typed is still there, and selected.
    await expect(field).toHaveValue('wrong');
    await mail.keyboard.type('right');
    await expect(field).toHaveValue('right');
    await mail.getByText('Details').click();
    await expect(said).toBeVisible();
    await button(mail, 'Sign in').click();
    await expect(heading(mail, 'robin@okafor.example is set up')).toBeVisible();
    expect(await added(mail)).toMatchObject({ email: 'robin@okafor.example', password: 'right', smtp_password: null, oauth_flow: null, config: { incoming: { protocol: 'imap', server: { host: 'imap.okafor.example' } } } });
  });

  test('that is refused for sending is asked for once more, for that server alone', async ({ mail }) => {
    await begin(mail, 'robin@okafor.example');
    await signIn(mail, 'smtp');
    await expect(mail.getByText('smtp.okafor.example, the server for sending, did not accept your password.')).toBeVisible();
    await expect(mail.getByLabel('Password for sending')).toBeFocused();
    await expect(mail.getByLabel('Password', { exact: true })).toHaveValue('smtp');
    await mail.keyboard.type('another');
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'robin@okafor.example is set up')).toBeVisible();
    expect(await added(mail)).toMatchObject({ password: 'smtp', smtp_password: 'another' });
  });

  test('for apps is what Google needs without a registration', async ({ mail }) => {
    await begin(mail, 'robin@gmail.com');
    await expect(heading(mail, 'Sign in to Google')).toBeVisible();
    await expect(mail.getByText(/only to programs that are registered there, and this build of Postrider is not/)).toBeVisible();
    await button(mail, 'Create an app password').click();
    await expect.poll(() => asked<OpenUrlReq>(mail, 'app.open_url')).toMatchObject([{ url: 'https://myaccount.google.com/apppasswords' }]);
    // Google shows it in groups of four.
    await signIn(mail, 'abcd efgh ijkl mnop', 'App password');
    await expect(heading(mail, 'robin@gmail.com is set up')).toBeVisible();
    expect(await added(mail)).toMatchObject({ password: 'abcdefghijklmnop', config: { sign_in: { type: 'app_password' }, incoming: { protocol: 'imap', server: { host: 'imap.gmail.com' } } } });
  });

  test('can be a token, which is not mistaken for a password and survives a look at another way', async ({ mail }) => {
    await begin(mail, 'robin@fastmail.com');
    await expect(mail.getByText(/^Create an API token in the settings of Fastmail/)).toBeVisible();
    await mail.getByLabel('API token', { exact: true }).fill('fmu1-secret');
    await button(mail, 'IMAP with an app password').click();
    await expect(mail.getByLabel('App password', { exact: true })).toHaveValue('');
    await mail.keyboard.press('Escape');
    // The provider shows it only once.
    await expect(mail.getByLabel('API token', { exact: true })).toHaveValue('fmu1-secret');
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'robin@fastmail.com is set up')).toBeVisible();
    expect(await added(mail)).toMatchObject({ password: 'fmu1-secret', config: { incoming: { protocol: 'jmap' }, outgoing: { protocol: 'same_as_incoming' }, sign_in: { type: 'api_token' } } });
  });

  test('goes to a server nothing vouches for only after a question', async ({ mail }) => {
    await begin(mail, 'robin@hosted.example');
    await signIn(mail, 'open sesame');
    await expect(heading(mail, 'Is this your mail server?')).toBeVisible();
    await expect(mail.getByRole('listitem')).toHaveText('mx.cheaphost.example');
    expect(await asked(mail, 'accounts.add')).toEqual([]);
    await button(mail, 'No, go back').click();
    await expect(mail.getByLabel('Password', { exact: true })).toHaveValue('open sesame');
    await mail.keyboard.press('Enter');
    await button(mail, 'Yes, sign in there').click();
    await expect(heading(mail, 'robin@hosted.example is set up')).toBeVisible();
    expect(await asked(mail, 'accounts.add')).toHaveLength(1);
  });

  test('is not sent there by the second click of a double click', async ({ mail }) => {
    await begin(mail, 'robin@hosted.example');
    await button(mail, 'Use another user name').click();
    await mail.getByLabel('Password', { exact: true }).fill('open sesame');
    // Here one button is where the other one was.
    const at = (await button(mail, 'Sign in').boundingBox())!;
    await mail.mouse.move(at.x + 20, at.y + 4);
    await mail.mouse.down();
    await mail.mouse.up();
    await expect(heading(mail, 'Is this your mail server?')).toBeVisible();
    const yes = (await button(mail, 'Yes, sign in there').boundingBox())!;
    expect(at.y + 4).toBeLessThan(yes.y + yes.height);
    await mail.mouse.down({ clickCount: 2 });
    await mail.mouse.up({ clickCount: 2 });
    await expect(button(mail, 'Yes, sign in there')).toBeEnabled();
    expect(await asked(mail, 'accounts.add')).toEqual([]);
    await expect(heading(mail, 'Is this your mail server?')).toBeVisible();
  });

  test('can go with another user name than the address', async ({ mail }) => {
    // A company server asks for it at once.
    await begin(mail, 'robin@exchange.example');
    await expect(mail.getByLabel('Password', { exact: true })).toBeFocused();
    await expect(mail.getByLabel('User name')).toHaveValue('robin@exchange.example');
    await expect(mail.getByText('The address, or DOMAIN\\name.')).toBeVisible();
    await signIn(mail, 'wrong');
    await expect(mail.getByText('The user name may have to be written as DOMAIN\\name.')).toBeVisible();
    await mail.getByLabel('User name').fill('EXCHANGE\\robin');
    await signIn(mail, 'open sesame');
    await expect(heading(mail, 'robin@exchange.example is set up')).toBeVisible();
    const exchange: AccountConfig = { incoming: { protocol: 'ews', url: 'https://mail.exchange.example/EWS/Exchange.asmx', username: 'EXCHANGE\\robin' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'password' } };
    expect(await added(mail)).toEqual({ email: 'robin@exchange.example', name: 'robin@exchange.example', display_name: '', color: null, password: 'open sesame', smtp_password: null, oauth_flow: null, config: exchange });

    // Everybody else is asked when it may be the reason, or says so.
    await button(mail, 'Add another account').click();
    await address(mail).fill('robin@okafor.example');
    await mail.keyboard.press('Enter');
    await expect(mail.getByLabel('Password', { exact: true })).toBeFocused();
    await expect(mail.getByLabel('User name')).toHaveCount(0);
    await button(mail, 'Use another user name').click();
    await expect(mail.getByLabel('User name')).toBeFocused();
    await mail.keyboard.type('u4711');
    await signIn(mail, 'open sesame');
    await expect(heading(mail, 'robin@okafor.example is set up')).toBeVisible();
    expect((await added(mail)).config).toMatchObject({ incoming: { server: { username: 'u4711' } }, outgoing: { server: { username: 'u4711' } } });
  });

  test('stays in its field when the wait is cancelled, and an account that came about all the same is shown', async ({ mail }) => {
    await begin(mail, 'robin@okafor.example');
    await signIn(mail, 'wrong');
    await button(mail, 'Cancel').click();
    await expect(button(mail, 'Sign in')).toBeFocused();
    await expect(mail.getByLabel('Password', { exact: true })).toHaveValue('wrong');
    // The engine stops as well, and nothing of it is of interest any more.
    expect(await asked(mail, 'accounts.cancel_setup')).toHaveLength(1);
    await mail.waitForTimeout(1300);
    await expect(mail.getByRole('alert')).toHaveCount(0);
    await signIn(mail, 'right');
    await expect(mail.getByText('Connecting to')).toBeVisible();
    // This time it comes too late.
    await mail.evaluate(() => window.demo.fail('accounts.cancel_setup', { kind: 'internal', message: '' }));
    await mail.keyboard.press('Escape');
    await expect(heading(mail, 'Sign in to okafor.example')).toBeVisible();
    await expect(heading(mail, 'robin@okafor.example is set up')).toBeVisible();
    expect(await asked(mail, 'accounts.add')).toHaveLength(2);
  });

  test('for a program on this computer is explained as such', async ({ mail }) => {
    await begin(mail, 'robin@proton.me');
    await expect(mail.getByText('It goes to a program on this computer, and nowhere else.')).toBeVisible();
    await mail.evaluate(() => window.demo.fail('accounts.add', { kind: 'network', message: '127.0.0.1 refused the connection on port 1143', server: 'incoming' }));
    await signIn(mail, 'bridge-password');
    await expect(mail.getByText('No program on this computer answers on port 1143.')).toBeVisible();
    await expect(button(mail, 'Sign in')).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'Do you know this program?')).toBeVisible();
    await expect(mail.getByRole('checkbox')).toHaveCount(0);
    await button(mail, 'Accept its certificate').click();
    await expect(mail.getByText('It is the one you have accepted for port 1143, so there is nothing new to compare. It has to be accepted for port 1025 as well.')).toBeVisible();
    await button(mail, 'Accept it here as well').click();
    await expect(heading(mail, 'robin@proton.me is set up')).toBeVisible();
    const username = 'robin@proton.me';
    expect(await added(mail)).toEqual({ email: username, name: username, display_name: '', color: null, password: 'bridge-password', smtp_password: null, oauth_flow: null, config: {
      incoming: { protocol: 'imap', server: server('127.0.0.1', 1143, username, 'start_tls') }, outgoing: { protocol: 'smtp', server: server('127.0.0.1', 1025, username, 'start_tls') }, sieve: null, sign_in: { type: 'password' },
    } });
  });

  test('is refused for a reason that the engine often knows', async ({ mail }) => {
    await begin(mail, 'robin@okafor.example');
    await mail.evaluate(() => window.demo.fail('accounts.add', { kind: 'auth', message: 'Access with IMAP is switched off for this account. It can be switched on in the settings of the provider', server: 'incoming' }));
    await signIn(mail, 'open sesame');
    await expect(mail.getByRole('alert')).toHaveText('imap.okafor.example did not accept this password. Access with IMAP is switched off for this account. It can be switched on in the settings of the provider.');
    // Nothing is left to guess.
    await expect(mail.getByText(/two-step verification/)).toHaveCount(0);
    await mail.evaluate(() => window.demo.fail('accounts.add', { kind: 'tls_required', message: 'imap.okafor.example only offers outdated encryption', server: 'incoming' }));
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('imap.okafor.example only offers outdated encryption. Your password was not sent.')).toBeVisible();
  });
});

test('nothing in the answer of a hostile server is more than text', async ({ mail }) => {
  const long = 'W'.repeat(3000);
  const evil = '<img src=x onerror="document.title=1"><b>bold</b>';
  await find(mail, 'robin@okafor.example', { provider: `${evil}${long}`, candidates: [
    candidate(`IMAP ${evil}`, 'mail.okafor.example', { hint: `${evil} ${long}`, help_url: 'javascript:alert(1)' }),
    // Two of the same name, which must not stop the page.
    candidate(`${evil}${long}`, 'one.okafor.example'), candidate(`${evil}${long}`, 'two.okafor.example'),
    candidate('Mail to somebody', 'three.okafor.example', { help_url: 'mailto:somebody@evil.example' }),
  ] });
  await expect(heading(mail, /^Sign in to <img src=x/)).toBeVisible();
  await expect(mail.getByLabel('Password', { exact: true })).toBeFocused();
  await expect(mail.getByLabel('Password', { exact: true })).toBeInViewport({ ratio: 1 });
  await expect(mail.locator('.page img, .page b')).toHaveCount(0);
  await expect(button(mail, 'Open the help page')).toHaveCount(0);
  // It wraps instead of making the page wider. What only the password store of the system reads has no width.
  expect(await mail.evaluate(() => [...document.querySelectorAll('.page, .page *:not(.visually-hidden)')].filter((e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).overflowX !== 'visible').length)).toBe(0);
  await button(mail, 'Mail to somebody').click();
  await expect(button(mail, 'Open the help page')).toHaveCount(0);
  expect(await asked(mail, 'app.open_url')).toEqual([]);
});

test.describe('signing in with the browser', () => {
  test('needs a registration, takes one of the user, and survives a refusal', async ({ mail }) => {
    await begin(mail, 'robin@outlook.com');
    await expect(heading(mail, 'Microsoft does not know this build of Postrider')).toBeVisible();
    await expect(mail.getByLabel('Application (client) ID')).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(mail.getByRole('alert')).toHaveText('Enter the application (client) ID.');
    await button(mail, 'How to register with Microsoft').click();
    await expect.poll(() => asked<OpenUrlReq>(mail, 'app.open_url')).toMatchObject([{ url: expect.stringMatching(/^https:\/\/learn\.microsoft\.com\//) }]);
    await expect(mail.getByText('As redirect URI choose “Public client/native (mobile & desktop)” and enter http://localhost')).toBeVisible();
    await mail.getByLabel('Application (client) ID').fill('11111111-2222-3333-4444-555555555555');
    await mail.keyboard.press('Enter');

    await expect(heading(mail, 'Go on in your browser')).toBeVisible();
    await expect(mail.getByLabel(/copy this address into your browser/)).toHaveValue(/^https:\/\/accounts\.example\/authorize/);
    await mail.evaluate(() => window.demo.browser({ kind: 'auth', message: 'Access was denied.', detail: 'access_denied' }));
    await expect(mail.getByText('Microsoft did not give Postrider access to your mail.')).toBeVisible();
    await expect(button(mail, 'Sign in with Microsoft')).toBeFocused();
    expect((await asked<Settings>(mail, 'settings.set')).at(-1)).toMatchObject({ oauth_clients: [{ provider: { type: 'microsoft' }, client_id: '11111111-2222-3333-4444-555555555555', client_secret: null }] });

    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'Go on in your browser')).toBeVisible();
    await mail.evaluate(() => window.demo.browser());
    await expect(heading(mail, 'You are signed in')).toBeVisible();
    await expect(heading(mail, 'robin@outlook.com is set up')).toBeVisible();
    expect(await added(mail)).toMatchObject({ password: null, oauth_flow: expect.stringMatching(/./), config: { incoming: { protocol: 'graph' } } });
  });

  test('opens the page again, can be called off, and goes without questions once there is a registration', async ({ mail }) => {
    await begin(mail, 'robin@gmail.com');
    await mail.getByRole('button', { name: /^Sign in with Google .*You can register it yourself\.$/ }).click();
    await expect(heading(mail, 'Google does not know this build of Postrider')).toBeVisible();
    await expect(button(mail, 'Use an app password')).toBeVisible();
    await mail.getByLabel('Client ID').fill('1234.apps.googleusercontent.com');
    await mail.getByLabel('Client secret').fill('GOCSPX-demo');
    await mail.evaluate(() => window.demo.fail('settings.set', { kind: 'storage', message: 'The disk is full.' }));
    await mail.keyboard.press('Enter');
    await expect(mail.getByRole('alert')).toHaveText('The disk is full.');
    // Ready to try the same again, and not to take the other way.
    await expect(button(mail, 'Save and sign in')).toBeFocused();
    await mail.keyboard.press('Enter');
    await button(mail, 'Open the page again').click();
    await expect.poll(() => asked<OpenUrlReq>(mail, 'app.open_url')).toMatchObject([{ url: 'https://accounts.example/authorize?client_id=demo' }]);
    await button(mail, 'Cancel').click();
    await expect(heading(mail, 'Sign in to Google')).toBeVisible();
    expect(await asked(mail, 'accounts.oauth_cancel')).toHaveLength(1);
    // Whatever still comes from there is for nobody.
    await mail.evaluate(() => { window.demo.browser(); window.demo.emit({ type: 'oauth', flow: 'demo-of-somebody-else', error: null }); });
    await expect(button(mail, 'Sign in with Google')).toBeVisible();
    expect(await asked(mail, 'accounts.add')).toEqual([]);
    await button(mail, 'Sign in with Google').click();
    await expect(heading(mail, 'Go on in your browser')).toBeVisible();
    await mail.evaluate(() => window.demo.browser());
    await expect(heading(mail, 'robin@gmail.com is set up')).toBeVisible();

    await button(mail, 'Add another account').click();
    await address(mail).fill('robin.okafor@gmail.com');
    await mail.keyboard.press('Enter');
    await expect(mail.getByText('Your browser opens a page of Google, where you sign in. Postrider never sees your password.')).toBeVisible();
    await button(mail, 'Sign in with Google').click();
    await expect(heading(mail, 'Go on in your browser')).toBeVisible();
    await mail.evaluate(() => window.demo.browser());
    await expect(heading(mail, 'robin.okafor@gmail.com is set up')).toBeVisible();
  });

  test('at a service that a company runs for itself asks for the same registration, and says where it leads', async ({ mail }) => {
    await begin(mail, 'robin@company.example');
    await expect(heading(mail, 'login.company.example does not know this build of Postrider')).toBeVisible();
    await expect(mail.getByText(/^Ask whoever runs login\.company\.example for a client ID for a desktop program/)).toBeVisible();
    await expect(button(mail, /^How to register/)).toHaveCount(0);
    await mail.getByLabel('Client ID').fill('postrider');
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'Go on in your browser')).toBeVisible();
    expect((await asked<Settings>(mail, 'settings.set')).at(-1)).toMatchObject({ oauth_clients: [{ provider: { type: 'custom', issuer: 'https://login.company.example' }, client_id: 'postrider', client_secret: null }] });
    await mail.keyboard.press('Escape');
    await expect(mail.getByText('Your browser opens a page of login.company.example, where you sign in.')).toBeVisible();
  });
});

test.describe('a certificate that proves nothing', () => {
  test('is accepted only deliberately, and then for good', async ({ mail }) => {
    await begin(mail, 'robin@selfsigned.example');
    await signIn(mail, 'open sesame');
    await expect(heading(mail, 'imap.selfsigned.example cannot prove its identity')).toBeVisible();
    await expect(mail.getByText('Your password has not been sent there.')).toBeVisible();
    await expect(mail.getByRole('definition').filter({ hasText: /^[\dA-F:]+$/ })).toHaveText(/^(?:[\dA-F]{2}:){31}[\dA-F]{2}$/);
    const accept = button(mail, 'Always accept this certificate');
    await expect(accept).toBeDisabled();
    await mail.getByRole('checkbox', { name: /I have compared the fingerprint/ }).check();
    await accept.click();
    // The server for sending shows the same one. It is asked for, but there is nothing to compare again.
    await expect(heading(mail, 'smtp.selfsigned.example uses the same certificate again')).toBeVisible();
    await expect(mail.getByText(/accepted for imap\.selfsigned\.example, .* accepted for smtp\.selfsigned\.example as well/)).toBeVisible();
    await expect(mail.getByRole('checkbox')).toHaveCount(0);
    expect(await asked(mail, 'accounts.trust_certificate')).toHaveLength(1);
    await button(mail, 'Accept it here as well').click();
    await expect(heading(mail, 'robin@selfsigned.example is set up')).toBeVisible();
    const sha256 = expect.stringMatching(/^[\da-f]{64}$/i);
    expect(await asked<TrustCertificateReq>(mail, 'accounts.trust_certificate')).toEqual([
      { host: 'imap.selfsigned.example', port: 993, trusted: true, sha256 },
      { host: 'smtp.selfsigned.example', port: 465, trusted: true, sha256 },
    ]);
    expect(await added(mail)).toMatchObject({ password: 'open sesame' });
  });

  test('is never accepted where a valid one is known', async ({ mail }) => {
    await begin(mail, 'robin@pinned.example');
    await signIn(mail, 'open sesame');
    await expect(heading(mail, 'imap.pinned.example cannot prove its identity')).toBeVisible();
    await expect(mail.getByText(/There is no exception for this server\. Either it had a valid certificate before/)).toBeVisible();
    await expect(button(mail, 'Always accept this certificate')).toHaveCount(0);
    await button(mail, 'Go back').click();
    await expect(mail.getByLabel('Password', { exact: true })).toHaveValue('open sesame');
  });
});

test('a certificate from the authority of a company is a matter for its IT department', async ({ mail }) => {
  await begin(mail, 'robin@intranet.example');
  await signIn(mail, 'open sesame');
  await expect(heading(mail, 'mail.intranet.example cannot prove its identity')).toBeVisible();
  await expect(mail.getByText(/^Companies and schools often have an authority of their own\. Their IT department can install it on this computer/)).toBeVisible();
  await expect(mail.getByText('Issued by an authority this computer does not trust')).toBeVisible();
  await expect(button(mail, 'Always accept this certificate')).toBeDisabled();
  await button(mail, 'Go back').click();
  // One that lies about everything it can lie about.
  const certificate = { host: 'mail.intranet.example', port: 443, sha256: 'ab'.repeat(32), subject: '', issuer: '<b>x</b>'.repeat(4000), not_after: Number.MAX_SAFE_INTEGER, reason: 'the certificate chain is not valid', can_trust: true };
  await mail.evaluate((c) => window.demo.fail('accounts.add', { kind: 'certificate', message: 'x', certificate: c, server: 'incoming' }), certificate);
  await mail.keyboard.press('Enter');
  await expect(mail.getByRole('definition').filter({ hasText: 'Not readable' })).toBeVisible();
  await expect(mail.getByRole('definition').filter({ hasText: 'Not stated' })).toBeVisible();
  await expect(button(mail, 'Always accept this certificate')).toBeInViewport({ ratio: 1 });
});

test.describe('by hand', () => {
  test('sends exactly what was entered, for every protocol', async ({ mail }) => {
    const me = 'dana@tidewater.example', login = 'TIDE\\dana';
    await open(mail, '?empty&still');
    await button(mail, 'Set up by hand').click();
    await mail.keyboard.type(me);
    const [incoming, outgoing, filters] = [part(mail, 'Receiving mail'), part(mail, 'Sending mail'), part(mail, 'Filters on the server')];
    const choose = (name: string) => incoming.getByText(name, { exact: true }).click();
    /** What arrives at the engine, which then says no, so that the form stays as it is. */
    const send = async (label = 'Sign in') => {
      await mail.evaluate(() => window.demo.fail('accounts.add', { kind: 'storage', message: 'The disk is full' }));
      const before = (await asked(mail, 'accounts.add')).length;
      await button(mail, label).click();
      await expect.poll(async () => (await asked(mail, 'accounts.add')).length).toBe(before + 1);
      await expect(mail.getByText('The disk is full.')).toBeVisible();
      return added(mail);
    };
    const all = { email: me, name: me, display_name: '', color: null, password: 'one', smtp_password: null, oauth_flow: null };

    await incoming.getByLabel('Server', { exact: true }).fill('mail.tidewater.example');
    await incoming.getByLabel('Encryption').selectOption('STARTTLS');
    await incoming.getByLabel('Authentication').selectOption('SCRAM-SHA-256');
    await incoming.getByLabel('User name').fill(login);
    await incoming.getByLabel('Password', { exact: true }).fill('one');
    await outgoing.getByLabel('Encryption').selectOption('STARTTLS');
    await outgoing.getByLabel('User name').fill('relay');
    await button(mail, 'Another password for sending').click();
    await expect(outgoing.getByLabel('Password for sending')).toBeFocused();
    await mail.keyboard.type('two');
    await filters.getByRole('switch').check();
    const smtp = { protocol: 'smtp', server: server('mail.tidewater.example', 587, 'relay', 'start_tls') } as const;
    const sieve = server('mail.tidewater.example', 4190, login, 'start_tls');
    expect(await send()).toEqual({ ...all, smtp_password: 'two', config: {
      incoming: { protocol: 'imap', server: { ...server('mail.tidewater.example', 143, login, 'start_tls'), auth: 'scram_sha256' } }, outgoing: smtp,
      sieve, sign_in: { type: 'password' },
    } });

    // The server for filters is next to whatever brings the mail, unless nothing could sign in there.
    await choose('POP3');
    await outgoing.getByLabel('Password for sending').fill('');
    await incoming.getByLabel('Encryption').selectOption('SSL/TLS');
    await incoming.getByLabel('Authentication').selectOption('Automatic');
    const pop = (keep_days: number | null): AccountConfig => ({ incoming: { protocol: 'pop3', server: server('mail.tidewater.example', 995, login), keep_days }, outgoing: smtp, sieve, sign_in: { type: 'password' } });
    expect(await send()).toEqual({ ...all, config: pop(null) });
    await incoming.getByLabel('Mail stays on the server').selectOption('For some days');
    await incoming.getByLabel('Days').fill('30');
    expect((await send()).config).toEqual(pop(30));
    await incoming.getByLabel('Mail stays on the server').selectOption('Not at all: remove it once it is here');
    expect((await send()).config).toEqual(pop(0));

    await choose('JMAP');
    const same = { protocol: 'same_as_incoming' } as const;
    const jmap = { protocol: 'jmap', session_url: 'https://mail.tidewater.example/.well-known/jmap', username: login } as const;
    expect(await send()).toEqual({ ...all, config: { incoming: jmap, outgoing: same, sieve, sign_in: { type: 'password' } } });
    // Whoever has entered a token and then says so need not enter it again.
    await incoming.getByLabel('Sign in with').selectOption('API token');
    await outgoing.getByRole('switch', { name: 'Send through the same service' }).uncheck();
    expect(await send()).toEqual({ ...all, config: { incoming: jmap, outgoing: smtp, sieve: null, sign_in: { type: 'api_token' } } });

    await choose('Exchange');
    await outgoing.getByRole('switch', { name: 'Send through the same service' }).check();
    expect(await send()).toEqual({ ...all, config: { incoming: { protocol: 'ews', url: 'https://mail.tidewater.example/EWS/Exchange.asmx', username: login }, outgoing: same, sieve: null, sign_in: { type: 'password' } } });
  });

  test('sends no password where the browser signs in', async ({ mail }) => {
    const me = 'dana@tidewater.example';
    await open(mail, '?empty&still');
    await button(mail, 'Set up by hand').click();
    await mail.keyboard.type(me);
    const incoming = part(mail, 'Receiving mail');
    await incoming.getByLabel('Password', { exact: true }).fill('left behind');
    await incoming.getByText('Microsoft Graph', { exact: true }).click();
    await button(mail, 'Sign in with Microsoft').click();
    await mail.getByLabel('Application (client) ID').fill('11111111-2222-3333-4444-555555555555');
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'Go on in your browser')).toBeVisible();
    const graph: AccountConfig = { incoming: { protocol: 'graph' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'oauth', provider: { type: 'microsoft' } } };
    expect((await asked<OAuthStartReq>(mail, 'accounts.oauth_start')).at(-1)).toEqual({ email: me, config: graph });
    // Not reached: the permission is still good, so nobody has to go to the browser again.
    await mail.evaluate(() => { window.demo.fail('accounts.add', { kind: 'network', message: 'Microsoft has a temporary problem', server: 'incoming' }); window.demo.browser(); });
    await expect(mail.getByText('Microsoft has a temporary problem.')).toBeVisible();
    await button(mail, 'Sign in with Microsoft').click();
    await expect(heading(mail, `${me} is set up`)).toBeVisible();
    const requests = await asked<AddAccountReq>(mail, 'accounts.add');
    expect(requests[0]).toEqual({ email: me, name: me, display_name: '', color: null, password: null, smtp_password: null, oauth_flow: expect.stringMatching(/^demo-/), config: graph });
    expect(requests[1]).toEqual(requests[0]);
    expect(await mail.evaluate(() => JSON.stringify(window.demo.calls))).not.toContain('left behind');
  });

  test('asks about a mistyped address as well', async ({ mail }) => {
    await open(mail, '?empty&still');
    await button(mail, 'Set up by hand').click();
    await mail.keyboard.type('robin@gmial.com');
    await part(mail, 'Receiving mail').getByLabel('Server', { exact: true }).fill('imap.gmail.com');
    await signIn(mail, 'open sesame');
    await expect(mail.getByRole('alert')).toHaveText('Did you mean robin@gmail.com? If the address is right as it is, sign in once more.');
    await expect(address(mail)).toBeFocused();
    expect(await asked(mail, 'accounts.add')).toEqual([]);
    // This was the only thing in the way, so it goes on.
    await button(mail, 'Yes, use that').click();
    await expect(heading(mail, 'robin@gmail.com is set up')).toBeVisible();
    expect(await added(mail)).toMatchObject({ email: 'robin@gmail.com', password: 'open sesame', config: { incoming: { server: { username: 'robin@gmail.com' } } } });
  });

  test('starts from an address alone, follows what is typed, and lets the filters go', async ({ mail }) => {
    await begin(mail, 'robin@nothing.example');
    await button(mail, 'Set up by hand').click();
    const [incoming, outgoing, filters] = [part(mail, 'Receiving mail'), part(mail, 'Sending mail'), part(mail, 'Filters on the server')];
    await expect(incoming.getByLabel('Server', { exact: true })).toBeFocused();
    await mail.keyboard.press('Enter');
    await expect(incoming.getByText('Enter the name of the server.')).toBeVisible();
    await expect(incoming.getByText('Enter the password.')).toBeVisible();
    await expect(incoming.getByLabel('Server', { exact: true })).toBeFocused();

    await mail.keyboard.type('https://IMAP.nothing.example:993/');
    await mail.keyboard.press('Tab');
    await expect(incoming.getByLabel('Server', { exact: true })).toHaveValue('imap.nothing.example');
    await expect(outgoing.getByLabel('Server', { exact: true })).toHaveValue('smtp.nothing.example');
    await expect(incoming.getByLabel('User name')).toHaveValue('robin@nothing.example');
    await incoming.getByLabel('Encryption').selectOption('STARTTLS');
    await expect(incoming.getByLabel('Port')).toHaveValue('143');
    await expect(incoming.getByRole('option', { name: /^None/ })).toBeDisabled();

    await filters.getByRole('switch').check();
    await expect(filters.getByLabel('Server', { exact: true })).toHaveValue('imap.nothing.example');
    await expect(filters.getByLabel('Port')).toHaveValue('4190');
    await signIn(mail, 'sieve');
    await expect(mail.getByText('imap.nothing.example, the server for filters, did not accept this password.')).toBeVisible();
    await button(mail, 'Go on without filters').click();
    await expect(heading(mail, 'robin@nothing.example is set up')).toBeVisible();
    const username = 'robin@nothing.example';
    expect((await added(mail)).config).toEqual({
      incoming: { protocol: 'imap', server: { host: 'imap.nothing.example', port: 143, tls: 'start_tls', username, auth: 'auto' } },
      outgoing: { protocol: 'smtp', server: { host: 'smtp.nothing.example', port: 465, tls: 'implicit', username, auth: 'auto' } },
      sieve: null, sign_in: { type: 'password' },
    });
  });

  test('POP3 starts from what was found, and says what becomes of the mail on the server', async ({ mail }) => {
    await begin(mail, 'robin@pop.example');
    await signIn(mail, 'wrong');
    await expect(mail.getByText(/POP3 may be switched off/)).toBeVisible();
    await button(mail, 'Set up by hand Choose protocol and servers yourself.').click();
    const incoming = part(mail, 'Receiving mail');
    await expect(incoming.getByRole('radio', { name: 'POP3' })).toBeChecked();
    await expect(incoming.getByLabel('Server', { exact: true })).toHaveValue('mail.pop.example');
    await expect(incoming.getByLabel('Mail stays on the server')).toHaveValue('until_deleted');
    // The error came along, and so did the password.
    await expect(incoming.getByLabel('Password', { exact: true })).toBeFocused();
    await expect(incoming.getByLabel('Password', { exact: true })).toHaveValue('wrong');
    await incoming.getByLabel('Mail stays on the server').selectOption('Not at all: remove it once it is here');
    await expect(incoming.getByText(/It then exists only on this computer/)).toBeVisible();
    await signIn(mail, 'right');
    await expect(heading(mail, 'robin@pop.example is set up')).toBeVisible();
    expect((await added(mail)).config).toMatchObject({ incoming: { protocol: 'pop3', keep_days: 0, server: { host: 'mail.pop.example', port: 995 } }, outgoing: { protocol: 'smtp' } });
  });

  test('keeps what was typed when the protocol changes, and offers for each what it can', async ({ mail }) => {
    await open(mail, '?empty&still');
    await button(mail, 'Set up by hand').click();
    await expect(address(mail)).toBeFocused();
    await mail.keyboard.type('dana@tidewater.example');
    const [incoming, outgoing] = [part(mail, 'Receiving mail'), part(mail, 'Sending mail')];
    const choose = (name: string) => incoming.getByText(name, { exact: true }).click();
    await incoming.getByLabel('Server', { exact: true }).fill('mail.tidewater.example');
    await incoming.getByLabel('User name').fill('TIDE\\dana');
    await expect(outgoing.getByLabel('User name')).toHaveValue('TIDE\\dana');

    await choose('Exchange');
    await expect(incoming.getByLabel('Address of the service')).toHaveValue('https://mail.tidewater.example/EWS/Exchange.asmx');
    await expect(incoming.getByLabel('User name')).toHaveValue('TIDE\\dana');
    await expect(outgoing.getByLabel('Server', { exact: true })).toHaveCount(0);
    await outgoing.getByRole('switch', { name: 'Send through the same service' }).uncheck();
    await expect(outgoing.getByLabel('Server', { exact: true })).toHaveValue('mail.tidewater.example');
    await choose('JMAP');
    await expect(incoming.getByLabel('Address of the service')).toHaveValue('https://mail.tidewater.example/.well-known/jmap');
    await choose('Microsoft Graph');
    await expect(incoming.getByLabel('Password')).toHaveCount(0);
    await expect(outgoing.getByRole('switch')).toHaveCount(0);
    // This is found out before the browser opens.
    await button(mail, 'Sign in with Microsoft').click();
    await expect(heading(mail, 'Microsoft does not know this build of Postrider')).toBeVisible();
    await mail.keyboard.press('Escape');
    await choose('IMAP');
    await expect(incoming.getByLabel('Server', { exact: true })).toHaveValue('mail.tidewater.example');

    // Without encryption a password only goes to this very computer.
    await incoming.getByLabel('Server', { exact: true }).fill('127.0.0.1');
    await incoming.getByLabel('Encryption').selectOption('None (only on this computer)');
    await incoming.getByLabel('Server', { exact: true }).fill('mail.tidewater.example');
    await expect(incoming.getByText(/Without encryption, others could read your password/)).toBeVisible();
    await signIn(mail, 'open sesame');
    await expect(incoming.getByLabel('Encryption')).toBeFocused();
    expect(await asked(mail, 'accounts.add')).toEqual([]);
  });

  test('never leaves out of sight what is going on, wherever Enter was pressed', async ({ mail }) => {
    await mail.setViewportSize({ width: 760, height: 620 });
    await begin(mail, 'robin@okafor.example');
    await button(mail, 'Set up by hand Choose protocol and servers yourself.').click();
    // The engine can say no at once. Nothing is disabled long enough for the keyboard to lose its place.
    await mail.evaluate(() => window.demo.fail('accounts.add', { kind: 'storage', message: 'The disk is full.' }));
    await signIn(mail, 'wrong');
    await expect(mail.getByRole('alert').filter({ hasText: 'The disk is full.' })).toBeInViewport({ ratio: 1 });
    await expect(button(mail, 'Sign in')).toBeFocused();
    await expect(button(mail, 'Sign in')).toBeInViewport({ ratio: 1 });

    await signIn(mail, 'wrong');
    await expect(mail.getByText('Checking the connection.')).toBeInViewport({ ratio: 1 });
    await expect(mail.getByText('imap.okafor.example did not accept this password.')).toBeInViewport({ ratio: 1 });
    await expect(mail.getByText(/IMAP may be switched off/)).toBeInViewport({ ratio: 1 });
    await expect(mail.getByLabel('Password', { exact: true })).toBeFocused();
  });

  test('shows a refusal at the field it is about', async ({ mail }) => {
    await begin(mail, 'robin@okafor.example');
    await mail.evaluate(() => window.demo.fail('accounts.add', { kind: 'tls_required', message: 'The server offers no encryption on this port', server: 'incoming' }));
    await signIn(mail, 'open sesame');
    await expect(mail.getByText('There is no safe connection to imap.okafor.example on port 993. The server offers no encryption on this port. Your password was not sent.')).toBeVisible();
    await button(mail, 'Check the settings').click();
    const incoming = part(mail, 'Receiving mail');
    await expect(incoming.getByLabel('Encryption')).toBeFocused();
    await expect(incoming.getByLabel('Encryption')).toHaveAttribute('aria-invalid', 'true');
    await mail.evaluate(() => window.demo.fail('accounts.add', { kind: 'network', message: 'The address of smtp.okafor.example could not be found', server: 'outgoing' }));
    await incoming.getByLabel('Encryption').selectOption('STARTTLS');
    await button(mail, 'Sign in').click();
    await expect(part(mail, 'Sending mail').getByLabel('Server', { exact: true })).toBeFocused();
    // All of it stands there, and once: whoever reads the message also sees what to do.
    const blame = mail.getByRole('alert');
    await expect(blame).toHaveCount(1);
    await expect(part(mail, 'Sending mail').getByRole('alert')).toContainText('The address of smtp.okafor.example could not be found. Check the name for typing errors.');
    await expect(blame).toBeInViewport({ ratio: 1 });
    await expect(part(mail, 'Sending mail').getByLabel('Server', { exact: true })).toHaveAccessibleDescription(/could not be found\. Check the name/);
    await mail.keyboard.press('Enter');
    await expect(heading(mail, 'robin@okafor.example is set up')).toBeVisible();
  });
});

test('several accounts come one after the other, and one that is there already is recognised', async ({ mail }) => {
  await open(mail, '?still#/add-account');
  await expect(heading(mail, 'Add an account')).toBeVisible();
  await expect(button(mail, 'Compose')).toBeVisible();
  await address(mail).fill('Robin@Okafor.example');
  await mail.keyboard.press('Enter');
  await expect(mail.getByText('You have already added robin@okafor.example.')).toBeVisible();
  expect(await asked(mail, 'accounts.discover')).toEqual([]);

  await address(mail).fill('robin@oldharbour.example');
  await mail.keyboard.press('Enter');
  await signIn(mail, 'open sesame');
  await expect(heading(mail, 'robin@oldharbour.example is set up')).toBeVisible();
  // The name from the other accounts, and a colour that none of them has.
  await expect(mail.getByLabel('Your name')).toHaveValue('Robin Okafor');
  const color = () => mail.getByRole('radio', { checked: true }).getAttribute('aria-label');
  const colors = ['Blue', await color()];
  await button(mail, 'Add another account').click();
  await expect(heading(mail, 'Add another account')).toBeVisible();
  await expect(address(mail)).toBeFocused();
  await expect(address(mail)).toHaveValue('');

  await mail.keyboard.type('robin@hinterland.example');
  await mail.keyboard.press('Enter');
  await expect(mail.getByLabel('Password', { exact: true })).toHaveValue('');
  await signIn(mail, 'another one');
  await expect(heading(mail, 'robin@hinterland.example is set up')).toBeVisible();
  expect(new Set([...colors, await color()]).size).toBe(3);
  await button(mail, 'Open the inbox').click();
  await expect(mail).toHaveURL(/#\/u\/\d+\/inbox$/);
});

test('what was typed is still there after looking something up, except the password', async ({ mail }) => {
  await open(mail, '?still#/add-account');
  await address(mail).fill('robin@nothing.example');
  await button(mail, 'Set up by hand').click();
  await part(mail, 'Receiving mail').getByLabel('Server', { exact: true }).fill('mail.elsewhere.example');
  await mail.getByLabel('Password', { exact: true }).fill('open sesame');
  await mail.getByRole('link', { name: 'Postrider, go to Inbox' }).click();
  await expect(mail.getByRole('row').first()).toBeVisible();
  await button(mail, 'Accounts').click();
  await mail.getByRole('menuitem', { name: 'Add another account' }).click();
  await expect(address(mail)).toHaveValue('robin@nothing.example');
  await button(mail, 'Set up by hand').click();
  await expect(part(mail, 'Receiving mail').getByLabel('Server', { exact: true })).toHaveValue('mail.elsewhere.example');
  await expect(mail.getByLabel('Password', { exact: true })).toHaveValue('');
});

test('the name and the colour are saved even if somebody goes on through the sidebar, and a failure keeps its place', async ({ mail }) => {
  await open(mail, '?still#/add-account');
  await address(mail).fill('robin@oldharbour.example');
  await mail.keyboard.press('Enter');
  await signIn(mail, 'open sesame');
  await expect(heading(mail, 'robin@oldharbour.example is set up')).toBeVisible();
  await mail.evaluate(() => window.demo.fail('identities.save', { kind: 'storage', message: 'The disk is full' }));
  await mail.getByLabel('Your name').fill('R. Okafor');
  await mail.getByTitle('Brown').click();
  await button(mail, 'Add another account').click();
  await expect(mail.getByRole('alert')).toHaveText('The disk is full.');
  // Enter means the same again, and not the other button.
  await expect(button(mail, 'Add another account')).toBeFocused();
  await mail.getByRole('link', { name: 'Postrider, go to Inbox' }).click();
  await expect(mail.getByRole('row').first()).toBeVisible();
  await expect.poll(async () => (await asked<{ name: string }>(mail, 'identities.save')).map((i) => i.name)).toEqual(['R. Okafor', 'R. Okafor']);
  await expect.poll(async () => (await asked<{ color: string }>(mail, 'accounts.update')).map((a) => a.color)).toEqual(['#7a5c4f']);
});
