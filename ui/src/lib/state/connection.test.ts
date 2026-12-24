import { beforeEach, describe, expect, it } from 'vitest';
import type { Account, ApiError, CertificateProblem, OAuthClient, ServerPart, SignIn, UpdateAccountReq } from '$lib/ipc/client';
import { fromConfig, type Servers } from '$lib/util/servers';
import { noSecrets, type Secrets } from '$lib/util/signin';
import { Connection, type Backend, type Mode } from './connection.svelte';
import { account, err, FakeEngine, imap, me, settled } from './fake-engine';

class Fake extends FakeEngine implements Backend {
  /** Which server has refused the account, as the page knows it. */
  no: ServerPart | undefined;
  news: string[] = [];
  refused = () => this.no;
  late = (a: Account, error: ApiError | null) => void this.news.push(`${a.name}: ${error?.kind ?? 'changed'}`);
}
const google: SignIn = { type: 'oauth', provider: { type: 'google' } };
const own: SignIn = { type: 'oauth', provider: { type: 'custom', issuer: 'https://login.okafor.example' } };
const typed = (password: string, sending = ''): Secrets => ({ ...noSecrets, password, sending });
const wrong: CertificateProblem = { host: 'imap.okafor.example', port: 143, sha256: 'ab', subject: 'x', issuer: 'x', not_after: 0, reason: 'self-signed', can_trust: true };

let b: Fake;
let c: Connection;
let done: string[];
const open = (mode: Mode, config = imap(), more: Partial<Account> = {}) => { c = new Connection({ ...account(1, me, config), ...more }, mode, (changed) => done.push(changed ? 'changed' : 'as it was'), b); };
const change = (what: Partial<Servers>) => c.edit({ ...c.servers, ...what });
const port = (n: string) => change({ imap: { ...c.servers.imap, port: n } });
const updates = () => b.sent<UpdateAccountReq>('accounts.update').map(({ config, password, smtp_password, oauth_flow }) => ({ config, password, smtp_password, oauth_flow }));
const nothing = { config: null, password: null, smtp_password: null, oauth_flow: null };
const calledOff = () => b.sent('accounts.cancel_setup').length;

beforeEach(() => {
  b = new Fake();
  done = [];
});

describe('another password', () => {
  it('is tried, and nothing else is touched', async () => {
    open('password');
    expect(c.asks).toBe('offered');
    await c.submit(noSecrets);
    expect(c.problem).toMatchObject({ at: 'password', text: 'Enter the password.' });
    expect(updates()).toEqual([]);
    await c.submit(typed('pass word'));
    expect(updates()).toEqual([{ ...nothing, password: 'pass word' }]);
    expect([done, c.busy]).toEqual([['changed'], false]);
  });
  it('is accepted the way it was copied', async () => {
    open('password', imap({ type: 'app_password' }));
    await c.submit(typed('abcd efgh', 'ijkl mnop'));
    // Nobody asked for another one for sending, whatever is left in that field.
    expect(updates()).toEqual([{ ...nothing, password: 'abcdefgh' }]);
  });
  it('can be the one for sending alone, if that is what was refused', async () => {
    b.no = 'outgoing';
    open('password');
    expect(c.separate).toBe(true);
    await c.submit(noSecrets);
    expect(c.problem).toMatchObject({ at: 'smtp_password', text: 'Enter the password for sending.' });
    await c.submit(typed('', 'other'));
    expect(updates()).toEqual([{ ...nothing, smtp_password: { type: 'own', password: 'other' } }]);
  });
  it('replaces the one for sending on demand, and only with the other one', async () => {
    open('password', imap(), { own_smtp_password: true });
    expect(c.separate).toBe(true);
    await c.submit(typed('new'));
    expect(updates()).toEqual([{ ...nothing, password: 'new' }]);
    c.setSeparate(false);
    // The server for sending has never been given the other one, so it cannot simply be used there.
    expect(c.asks).toBe('needed');
    await c.submit(noSecrets);
    expect(c.problem?.at).toBe('password');
    await c.submit(typed('new'));
    expect(updates()[1]).toEqual({ ...nothing, password: 'new', smtp_password: { type: 'same_as_incoming' } });
  });
  it('says which one was not accepted', async () => {
    open('password');
    b.fail('accounts.update', err('auth', { server: 'outgoing' }), err('auth', { server: 'incoming' }), err('network', { server: 'incoming' }));
    await c.submit(typed('x'));
    expect([c.problem?.at, c.separate, c.refused, done]).toEqual(['smtp_password', true, 1, []]);
    await c.submit(typed('x', 'y'));
    expect([c.problem?.at, c.refused]).toEqual(['password', 2]);
    // The servers have no fields here.
    await c.submit(typed('x', 'y'));
    expect(c.problem).toMatchObject({ at: null, text: expect.stringContaining('imap.okafor.example') });
  });
  it('goes on without filters if they are what is in the way', async () => {
    open('password');
    b.fail('accounts.update', err('auth', { server: 'filters' }));
    await c.submit(typed('x'));
    expect(c.problem?.part).toBe('filters');
    await c.withoutFilters(typed('x'));
    expect(updates()[1]).toEqual({ ...nothing, config: { ...imap(), sieve: null }, password: 'x' });
  });
});

describe('other servers', () => {
  it('sends nothing if nothing has changed', async () => {
    open('servers');
    expect([c.changed, c.asks]).toEqual([false, null]);
    await c.submit(noSecrets);
    expect([updates(), done]).toEqual([[], ['as it was']]);
  });
  it('points out what cannot be right before anything is sent', async () => {
    open('servers');
    port('99999');
    expect(c.errors).toEqual({});
    await c.submit(typed('x'));
    expect(Object.keys(c.errors)).toEqual(['incoming.port']);
    expect([c.refused, updates()]).toEqual([1, []]);
  });
  it('asks for the password if it would go somewhere else', async () => {
    open('servers');
    port('143');
    expect(c.asks).toBe('needed');
    await c.submit(noSecrets);
    expect(c.problem?.at).toBe('password');
    await c.submit(typed('x'));
    const { incoming, ...rest } = imap();
    expect(updates()).toEqual([{ ...nothing, password: 'x', config: { ...rest, incoming: { ...incoming, server: { ...('server' in incoming && incoming.server), port: 143 } } } }]);
    expect(done).toEqual(['changed']);
  });
  it('does without the password where it was already, until a server refuses it', async () => {
    open('servers');
    change({ imap: { ...c.servers.imap, auth: 'plain' } });
    expect(c.asks).toBeNull();
    b.fail('accounts.update', err('auth', { server: 'incoming' }));
    await c.submit(noSecrets);
    expect(updates()[0]).toMatchObject({ password: null });
    expect([c.problem?.at, c.asks]).toEqual(['password', 'needed']);
    await c.submit(noSecrets);
    expect(updates()).toHaveLength(1);
    await c.submit(typed('x'));
    expect(updates()[1]).toMatchObject({ password: 'x' });
  });
  it('asks for the one for sending alone if only that server is another', async () => {
    open('servers', imap(), { own_smtp_password: true });
    change({ smtp: { ...c.servers.smtp, port: '587', tls: 'start_tls' } });
    expect([c.asks, c.needsSending]).toEqual([null, true]);
    await c.submit(noSecrets);
    expect(c.problem?.at).toBe('smtp_password');
    await c.submit(typed('', 'other'));
    expect(updates()[0]).toMatchObject({ password: null, smtp_password: { type: 'own', password: 'other' } });
  });
  it('puts what a server says next to its field, until something is changed', async () => {
    open('servers');
    port('143');
    b.fail('accounts.update', err('timeout', { server: 'incoming' }));
    await c.submit(typed('x'));
    expect(Object.keys(c.errors)).toEqual(['incoming.port']);
    port('993');
    expect([c.errors, c.problem]).toEqual([{}, null]);
  });
});

describe('a certificate that proves nothing', () => {
  it('is shown, and accepted before the next attempt', async () => {
    open('servers');
    port('143');
    b.fail('accounts.update', err('certificate', { certificate: wrong }), err('certificate', { certificate: { ...wrong, port: 465 } }));
    await c.submit(typed('x'));
    expect(c.stage).toEqual({ name: 'certificate', certificate: wrong, known: null });
    await c.trust(typed('x'));
    expect(b.sent('accounts.trust_certificate')).toEqual([{ host: wrong.host, port: 143, sha256: 'ab', trusted: true }]);
    // The same one at the next server is nothing new.
    expect(c.stage).toEqual({ name: 'certificate', certificate: { ...wrong, port: 465 }, known: wrong });
    await c.trust(typed('x'));
    expect([updates().length, done]).toEqual([3, ['changed']]);
  });
  it('is recognised if the account has it already', async () => {
    open('servers', imap(), { certificate_exceptions: [{ ...wrong, port: 993 }] });
    port('143');
    b.fail('accounts.update', err('certificate', { certificate: wrong }));
    await c.submit(typed('x'));
    expect(c.stage).toMatchObject({ known: { port: 993 } });
    expect(c.back()).toBe(true);
    expect([c.stage.name, c.servers.imap.port, b.sent('accounts.trust_certificate')]).toEqual(['form', '143', []]);
  });
  it('is not trusted after all by somebody who went back meanwhile', async () => {
    open('servers');
    port('143');
    b.fail('accounts.update', err('certificate', { certificate: wrong }));
    await c.submit(typed('x'));
    b.hold = 'accounts.trust_certificate';
    const trusting = c.trust(typed('x'));
    c.back();
    b.release();
    await trusting;
    expect(b.sent<{ trusted: boolean }>('accounts.trust_certificate').map((t) => t.trusted)).toEqual([true, false]);
    expect(updates()).toHaveLength(1);
  });
  it('is kept apart from what cannot be accepted', async () => {
    open('password');
    b.fail('accounts.update', err('certificate', { certificate: { ...wrong, can_trust: false } }));
    await c.submit(typed('x'));
    await c.trust(typed('x'));
    expect([c.stage.name, b.sent('accounts.trust_certificate')]).toEqual(['certificate', []]);
  });
});

describe('cancelling', () => {
  it('ends the attempt and keeps the form, and only then the window', async () => {
    open('servers');
    port('143');
    b.hold = 'accounts.update';
    b.fail('accounts.update', err('cancelled'));
    const saving = c.submit(typed('x'));
    expect(c.busy).toBe(true);
    expect(c.back()).toBe(true);
    expect([calledOff(), c.busy, c.servers.imap.port]).toEqual([1, false, '143']);
    b.release();
    await saving;
    expect([c.problem, b.news, done]).toEqual([null, [], []]);
    expect(c.back()).toBe(false);
    expect(calledOff()).toBe(1);
  });
  it('may come too late', async () => {
    open('password');
    b.hold = 'accounts.update';
    const saving = c.submit(typed('x'));
    c.back();
    b.release();
    await saving;
    expect(done).toEqual(['changed']);
    // Something else is on its way already, and must not be cut off.
    open('password');
    b.hold = 'accounts.update';
    const first = c.submit(typed('x'));
    c.back();
    void c.submit(typed('y'));
    b.release();
    await first;
    expect([b.news, updates().length]).toEqual([[`${me}: changed`], 3]);
  });
  it('is not what leaving the page means: there is word of how it ended', async () => {
    b.fail('accounts.update', err('auth'));
    for (const _ of ['refused', 'accepted']) {
      open('password');
      b.hold = 'accounts.update';
      const saving = c.submit(typed('x'));
      c.dispose();
      b.release();
      await saving;
    }
    expect([b.news, calledOff(), done]).toEqual([[`${me}: auth`, `${me}: changed`], 0, []]);
  });
});

describe('signing in with the browser again', () => {
  it('begins at once with somebody everybody knows', async () => {
    open('browser', imap(google));
    await settled();
    expect([c.stage.name, c.browser.url]).toEqual(['browser', 'https://login.example/1']);
    b.answer('f1');
    await settled();
    expect(updates()).toEqual([{ ...nothing, oauth_flow: 'f1' }]);
    expect([done, b.sent('accounts.oauth_cancel')]).toEqual([['changed'], []]);
  });
  it('names a service that somebody entered, and waits for the answer', async () => {
    open('browser', imap(own));
    await settled();
    expect(c.stage).toEqual({ name: 'ask', provider: { type: 'custom', issuer: 'https://login.okafor.example' }, why: null });
    expect(b.calls).toEqual([]);
    void c.openBrowser();
    await settled();
    expect(c.stage.name).toBe('browser');
  });
  it('asks for a registration before the attempt, and goes on with it', async () => {
    b.known = [];
    open('browser', imap(google));
    await settled();
    expect(c.stage).toEqual({ name: 'client', provider: { type: 'google' } });
    expect(b.sent('accounts.oauth_start')).toEqual([]);
    const client: OAuthClient = { provider: { type: 'google' }, client_id: 'mine', client_secret: 's' };
    b.fail('settings.set', err('storage'));
    await c.saveClient(client);
    expect([c.stage.name, c.problem?.text]).toEqual(['client', '(storage).']);
    void c.saveClient(client);
    await settled();
    expect([b.own, c.stage.name]).toEqual([[client], 'browser']);
  });
  it('says why it did not work, and does not send anybody to the browser twice because of the network', async () => {
    open('browser', imap(google));
    await settled();
    b.answer('f1', err('auth'));
    await settled();
    expect(c.stage).toEqual({ name: 'ask', provider: { type: 'google' }, why: null });
    expect(c.problem?.text).toBe('Google did not give Postrider access to your mail.');
    b.fail('accounts.update', err('network'), err('state_expired'));
    void c.openBrowser();
    await settled();
    b.answer('f2');
    await settled();
    expect(c.stage.name).toBe('ask');
    // The permission is good for one more attempt, unless it has become too old.
    void c.openBrowser();
    await settled();
    expect(updates().map((u) => u.oauth_flow)).toEqual(['f2', 'f2']);
    expect(c.browser.url).toBe('https://login.example/3');
    expect(c.problem).toBeNull();
  });
  it('gives back what nobody needs any more', async () => {
    open('browser', imap(google));
    await settled();
    expect(c.back()).toBe(false);
    c.dispose();
    expect(b.sent('accounts.oauth_cancel')).toEqual([{ flow: 'f1' }]);
    open('browser', imap(google));
    await settled();
    b.fail('accounts.update', err('timeout'));
    b.answer('f2');
    await settled();
    c.dispose();
    expect(b.sent('accounts.oauth_cancel')).toEqual([{ flow: 'f1' }, { flow: 'f2' }]);
  });
});

describe('another way to sign in', () => {
  it('leads through the browser, and forgets the password for sending', async () => {
    open('servers', imap(), { own_smtp_password: true });
    change({ signIn: google });
    expect(c.asks).toBe('needed');
    // Whatever stands in fields that are no longer shown is not sent.
    void c.submit(typed('old', 'older'));
    await settled();
    expect(c.stage.name).toBe('browser');
    b.answer('f1');
    await settled();
    expect(updates()).toEqual([{ config: imap(google), password: null, smtp_password: { type: 'same_as_incoming' }, oauth_flow: 'f1' }]);
  });
  it('leads back to a password', async () => {
    open('servers', imap(google));
    change({ signIn: { type: 'password' } });
    expect(c.asks).toBe('needed');
    await c.submit(typed('x'));
    expect(updates()).toEqual([{ ...nothing, config: imap(), password: 'x' }]);
  });
  it('is not necessary if the permission is good for the new servers as well', async () => {
    open('servers', imap(google));
    port('143');
    expect(c.asks).toBeNull();
    b.fail('accounts.update', err('auth', { message: 'Sign in again in the browser, because the servers have changed' }));
    await c.submit(noSecrets);
    expect(updates()[0]).toMatchObject({ oauth_flow: null });
    expect(c.stage).toEqual({ name: 'ask', provider: { type: 'google' }, why: 'Sign in again in the browser, because the servers have changed.' });
    expect(c.problem).toBeNull();
    void c.openBrowser();
    await settled();
    b.answer('f1');
    await settled();
    expect(updates()[1]).toMatchObject({ oauth_flow: 'f1', config: { incoming: { server: { port: 143 } } } });
    expect(done).toEqual(['changed']);
  });
  it('goes back to the form with everything in it', async () => {
    open('servers');
    change({ signIn: own, issuer: 'https://login.okafor.example' });
    void c.submit(noSecrets);
    await settled();
    expect(c.back()).toBe(true);
    expect([c.stage.name, c.signIn, b.sent('accounts.oauth_cancel')]).toEqual(['form', own, [{ flow: 'f1' }]]);
    // The service that was asked for a registration may be the wrong one.
    b.fail('accounts.oauth_start', err('invalid', { message: 'This provider wants a client ID, and there is none in the settings' }));
    await c.submit(noSecrets);
    expect(c.stage.name).toBe('client');
    c.back();
    expect(c.servers).toEqual({ ...fromConfig(imap(own), me), sieve: c.servers.sieve });
  });
});
