// Adding accounts of real servers, by clicking.
import type { Page } from '@playwright/test';
import { createServer, type AddressInfo } from 'node:net';
import { expect, test, type App } from './app';
import { goThrough, host, port, signInService, User } from './servers';

const button = (page: Page, name: string) => page.getByRole('button', { name, exact: true });
const part = (page: Page, name: 'Receiving mail' | 'Sending mail' | 'Filters on the server') => page.getByRole('region', { name });
/** Nobody on the internet knows the servers of the testbed, so the way leads to the form. */
async function byHand(page: Page, user: User): Promise<void> {
  await page.getByLabel('Email address').fill(user.name);
  await page.keyboard.press('Enter');
  await page.getByRole('button', { name: /^(Set up by hand$|Choose the servers yourself)/ }).click({ timeout: 40_000 });
}
async function connection(page: Page, user: User): Promise<void> {
  const incoming = part(page, 'Receiving mail'), outgoing = part(page, 'Sending mail');
  await incoming.getByLabel('Server', { exact: true }).fill(host);
  await incoming.getByLabel('Port', { exact: true }).fill(String(port(user.kind === 'full' ? 'FULL_IMAPS' : 'MINIMAL_IMAPS')));
  await outgoing.getByLabel('Server', { exact: true }).fill(host);
  await outgoing.getByLabel('Port', { exact: true }).fill(String(port('SUBMISSIONS')));
  if (user.sender !== user.name) await outgoing.getByLabel('User name', { exact: true }).fill(user.sender);
}

for (const kind of ['full', 'minimal'] as const) {
  test(`from an address to the inbox (${kind})`, async ({ app }) => {
    const { page } = app;
    const user = new User(kind);
    await user.deliver({ subject: 'Here before you were', text: 'Welcome' });
    await byHand(page, user);
    await connection(page, user);
    await part(page, 'Receiving mail').getByLabel('Password', { exact: true }).fill(user.password);
    await button(page, 'Sign in').click();
    await expect(page.getByRole('heading', { name: `${user.name} is set up` })).toBeVisible();
    await page.getByLabel('Your name').fill('Robin Okafor');
    await page.keyboard.press('Enter');
    await button(page, 'Open the inbox').click();
    await expect(app.row('Here before you were')).toBeVisible();
    const { accounts } = await app.call('app.bootstrap', {});
    expect(accounts).toMatchObject([{ email: user.name, identities: [{ name: 'Robin Okafor', email: user.name }] }]);
  });
}

test('JMAP needs nothing but the address of the server', async ({ app }) => {
  const { page } = app;
  const user = new User('stalwart');
  await user.deliver({ subject: 'Here before you were' });
  await byHand(page, user);
  const incoming = part(page, 'Receiving mail');
  await incoming.getByText('JMAP', { exact: true }).click();
  await incoming.getByLabel('Address of the service').fill(`https://localhost:${port('STALWART_HTTPS')}`);
  await incoming.getByLabel('Password', { exact: true }).fill(user.password);
  await button(page, 'Sign in').click();
  await expect(page.getByRole('heading', { name: `${user.name} is set up` })).toBeVisible();
  await page.keyboard.press('Enter');
  await button(page, 'Open the inbox').click();
  await expect(app.row('Here before you were')).toBeVisible();
});

test('a wrong password is said where it was typed, and the right one goes on from there', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await byHand(page, user);
  await connection(page, user);
  const password = part(page, 'Receiving mail').getByLabel('Password', { exact: true });
  await password.fill('not this one');
  await button(page, 'Sign in').click();
  await expect(part(page, 'Receiving mail').getByRole('alert')).toContainText('did not accept');
  await expect(password).toBeFocused();
  await password.fill(user.password);
  await button(page, 'Sign in').click();
  await expect(page.getByRole('heading', { name: `${user.name} is set up` })).toBeVisible();
});

test('nothing is entrusted to a server with a certificate of its own, unless the user says so', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await byHand(page, user);
  await connection(page, user);
  await part(page, 'Receiving mail').getByLabel('Port', { exact: true }).fill(String(port('SELF_SIGNED_IMAPS')));
  await part(page, 'Receiving mail').getByLabel('Password', { exact: true }).fill(user.password);
  await button(page, 'Sign in').click();
  // It runs on this computer, as a bridge program would.
  await expect(page.getByRole('heading', { name: 'Do you know this program?' })).toBeVisible();
  await expect(page.getByText('Self-signed certificate')).toBeVisible();
  expect((await app.call('app.bootstrap', {})).accounts).toEqual([]);
  await button(page, 'Accept its certificate').click();
  await expect(page.getByRole('heading', { name: `${user.name} is set up` })).toBeVisible();

  // Whoever has second thoughts finds it in the settings, and is asked the same question again.
  await page.keyboard.press('Enter');
  await button(page, 'Open the inbox').click();
  await page.getByRole('button', { name: 'Accounts', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Manage accounts' }).click();
  await button(page, 'Stop trusting it').click();
  await page.getByRole('dialog').getByRole('button', { name: 'Stop trusting it' }).click();
  await button(page, 'Fix').click();
  await page.getByRole('dialog', { name: 'Do you know this program?' }).getByRole('button', { name: 'Accept its certificate' }).click();
  await expect(page.getByRole('article', { name: user.name })).toContainText('Up to date');
});

/** After "Sign in": the account is there, and so is its mail. */
async function toInbox(app: App, user: User, subject: string): Promise<void> {
  await expect(app.page.getByRole('heading', { name: `${user.name} is set up` })).toBeVisible();
  // Past the name and the colour.
  await app.page.keyboard.press('Enter');
  await button(app.page, 'Open the inbox').click();
  await expect(app.row(subject)).toBeVisible();
}

test('a drop box (POP3)', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Left at the door' });
  await byHand(page, user);
  await part(page, 'Receiving mail').getByText('POP3', { exact: true }).click();
  await connection(page, user);
  await part(page, 'Receiving mail').getByLabel('Port', { exact: true }).fill(String(port('FULL_POP3S')));
  await part(page, 'Receiving mail').getByLabel('Password', { exact: true }).fill(user.password);
  await page.keyboard.press('Enter');
  await toInbox(app, user, 'Left at the door');
  // It is copied, not taken away.
  expect(await user.messages()).toHaveLength(1);
});

test('Stalwart, with one server for each direction', async ({ app }) => {
  const { page } = app;
  const user = new User('stalwart');
  await user.deliver({ subject: 'By the old way' });
  await byHand(page, user);
  await connection(page, user);
  const [incoming, outgoing] = [part(page, 'Receiving mail'), part(page, 'Sending mail')];
  await incoming.getByLabel('Port', { exact: true }).fill(String(port('STALWART_IMAPS')));
  await outgoing.getByLabel('Port', { exact: true }).fill(String(port('STALWART_SUBMISSION')));
  await outgoing.getByLabel('Encryption').selectOption('STARTTLS');
  await outgoing.getByLabel('Port', { exact: true }).fill(String(port('STALWART_SUBMISSION')));
  await incoming.getByLabel('Password', { exact: true }).fill(user.password);
  await page.keyboard.press('Enter');
  await toInbox(app, user, 'By the old way');
});

test('signing in with the browser, where the provider first wants to know the program', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Without a password' });
  await byHand(page, user);
  const incoming = part(page, 'Receiving mail');
  await incoming.getByLabel('Sign in with').selectOption('Another provider, in the browser');
  await incoming.getByLabel('Address of the sign-in service').fill(signInService);
  await connection(page, user);
  await button(page, `Sign in with ${signInService}`).click();
  // The key to the mail would go to a server that has nothing to do with the service.
  await expect(page.getByRole('alert')).toContainText(`handed to ${host}, which does not belong to the service where you sign in. Check the names of the servers`);
  for (const p of ['Receiving mail', 'Sending mail'] as const) await part(page, p).getByLabel('Server', { exact: true }).fill('localhost');
  await button(page, `Sign in with ${signInService}`).click();
  await page.getByLabel('Client ID').fill('postrider');
  expect(await app.opened()).toEqual([]);
  await button(page, 'Save and sign in').click();
  await expect(page.getByRole('heading', { name: 'Go on in your browser' })).toBeVisible();
  const address = await page.getByLabel('copy this address into your browser').inputValue();
  expect(await app.opened()).toEqual([{ url: address }]);
  expect(await goThrough(address)).toContain('Go back to Postrider');
  await toInbox(app, user, 'Without a password');
});

test('what is wrong with a server is said where it was typed, with what to do about it', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await byHand(page, user);
  await connection(page, user);
  const [incoming, outgoing] = [part(page, 'Receiving mail'), part(page, 'Sending mail')];
  await incoming.getByLabel('Password', { exact: true }).fill(user.password);
  const refused = async (where: typeof incoming, field: string, text: RegExp) => {
    await button(page, 'Sign in').click();
    await expect(where.getByLabel(field, { exact: true })).toBeFocused();
    await expect(where.getByRole('alert')).toHaveText(text);
    await expect(page.getByRole('alert')).toHaveCount(1);
    await expect(where.getByRole('alert')).toBeInViewport({ ratio: 1 });
  };
  await incoming.getByLabel('Server', { exact: true }).fill('imap.nowhere.invalid');
  await refused(incoming, 'Server', /^The address of imap\.nowhere\.invalid could not be found\. Check the name for typing errors\./);
  await incoming.getByLabel('Server', { exact: true }).fill(host);
  // Nobody listens there.
  await incoming.getByLabel('Port', { exact: true }).fill('9');
  await refused(incoming, 'Port', /^No program on this computer answers on port 9\. Start the program/);
  // One that would take the password without encryption.
  await incoming.getByLabel('Encryption').selectOption('STARTTLS');
  await incoming.getByLabel('Port', { exact: true }).fill(String(port('FULL_IMAP_NO_STARTTLS')));
  await refused(incoming, 'Encryption', /Your password was not sent\./);
  await incoming.getByLabel('Encryption').selectOption('SSL/TLS');
  await incoming.getByLabel('Port', { exact: true }).fill(String(port('FULL_IMAPS')));
  await outgoing.getByLabel('Server', { exact: true }).fill('smtp.nowhere.invalid');
  await refused(outgoing, 'Server', /^The address of smtp\.nowhere\.invalid could not be found\. Check/);
  expect((await app.call('app.bootstrap', {})).accounts).toEqual([]);
  await outgoing.getByLabel('Server', { exact: true }).fill(host);
  await button(page, 'Sign in').click();
  await expect(page.getByRole('heading', { name: `${user.name} is set up` })).toBeVisible();
});

test('a server that never answers can be left at any time', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  const silent = createServer((s) => s.on('error', () => {}).resume());
  await new Promise<void>((ready) => silent.listen(0, host, ready));
  const here = () => new Promise<number>((resolve) => silent.getConnections((_, n) => resolve(n)));
  try {
    await byHand(page, user);
    await connection(page, user);
    const incoming = part(page, 'Receiving mail');
    await incoming.getByLabel('Port', { exact: true }).fill(String((silent.address() as AddressInfo).port));
    await incoming.getByLabel('Password', { exact: true }).fill(user.password);
    await button(page, 'Sign in').click();
    await expect.poll(here).toBe(1);
    await button(page, 'Cancel').click();
    await expect(button(page, 'Sign in')).toBeFocused();
    await expect.poll(here).toBe(0);
    await expect(page.getByRole('alert')).toHaveCount(0);
    expect((await app.call('app.bootstrap', {})).accounts).toEqual([]);
    // Everything typed is still there.
    await incoming.getByLabel('Port', { exact: true }).fill(String(port('FULL_IMAPS')));
    await button(page, 'Sign in').click();
    await expect(page.getByRole('heading', { name: `${user.name} is set up` })).toBeVisible();
  } finally {
    silent.close();
  }
});

test('an account that is there already is opened, not added again', async ({ app }) => {
  const { page } = app;
  const user = new User('full');
  await user.deliver({ subject: 'Once is enough' });
  await app.add(user);
  await button(page, 'Accounts').click();
  await page.getByRole('menuitem', { name: 'Add another account' }).click();
  await page.getByLabel('Email address').fill(user.name.toUpperCase());
  await page.keyboard.press('Enter');
  await expect(page.getByText(`You have already added ${user.name}.`)).toBeVisible();
  await button(page, 'Open its inbox').click();
  await expect(app.row('Once is enough')).toBeVisible();
  expect((await app.call('app.bootstrap', {})).accounts).toHaveLength(1);
});
