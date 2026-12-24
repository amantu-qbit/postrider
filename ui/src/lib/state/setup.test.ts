import { beforeEach, describe, expect, it } from 'vitest';
import type { Account, AccountConfig, AddAccountReq, ApiError, BridgeSearch, Candidate, CertificateProblem, Discovery, Method, OAuthClient, SignIn, TlsMode } from '$lib/ipc/client';
import { blank } from '$lib/util/servers';
import { noSecrets, type Secrets } from '$lib/util/signin';
import { account, err, FakeEngine, imap, me, settled } from './fake-engine';
import { Setup, type Backend, type Draft } from './setup.svelte';

const secret: Secrets = { ...noSecrets, password: 'pass word' };
const google: SignIn = { type: 'oauth', provider: { type: 'google' } };
const jmap: AccountConfig = { incoming: { protocol: 'jmap', session_url: 'https://api.okafor.example/session', username: me }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'api_token' } };
const graph: AccountConfig = { incoming: { protocol: 'graph' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'oauth', provider: { type: 'microsoft' } } };
const candidate = (config: AccountConfig, more: Partial<Candidate> = {}): Candidate => ({ config, label: config.incoming.protocol, source: 'dns', needs_client_id: false, hint: null, help_url: null, unverified_hosts: [], ...more });

class Fake extends FakeEngine implements Backend {
  found: Discovery = { provider: 'okafor.example', candidates: [candidate(imap())] };
  bridge: BridgeSearch = { imap: null, smtp: null, certificate: null, other: null };
  complaints: string[] = [];
  have: Account[] = [];
  lateNews: string[] = [];
  accounts = () => this.have;
  late = (email: string, error: ApiError | null) => void this.lateNews.push(`${email}: ${error?.kind ?? 'added'}`);
  complain = (e: unknown) => void this.complaints.push((e as ApiError).kind);

  protected override reply(method: Method, params: unknown): unknown {
    if (method === 'accounts.discover') return this.found;
    if (method === 'accounts.find_bridge') return this.bridge;
    if (method !== 'accounts.add') return undefined;
    const { email, config, display_name, color } = params as AddAccountReq;
    const id = this.have.length + 1;
    const plain = account(id, email, config);
    const added = { ...plain, color: color ?? `#00000${id}`, identities: plain.identities.map((i) => ({ ...i, name: display_name })) };
    this.have = [...this.have, added];
    return added;
  }
}

let b: Fake;
let forgotten: number;
let finished: (Account | null)[];
let s: Setup;
const make = (first = false, draft: Draft | null = null) => new Setup({ first, draft, forget: () => forgotten++, finish: (a) => finished.push(a) }, b);
/** Up to the point where a password can be entered, so that `forgotten` counts from there. */
const go = async (email = me) => { s.setAddress(email); await s.start(); forgotten = 0; };
const adds = () => b.sent<AddAccountReq>('accounts.add');
const selfSigned: CertificateProblem = { host: 'imap.okafor.example', port: 993, sha256: 'ab', subject: 'x', issuer: 'x', not_after: 0, reason: 'self-signed', can_trust: true };

beforeEach(() => {
  b = new Fake();
  [forgotten, finished] = [0, []];
  s = make();
});

describe('from the address to the way of signing in', () => {
  it('opens the best way and adds the account with what was entered', async () => {
    await go(`Robin <${me}>`);
    expect(b.sent('accounts.discover')).toEqual([{ email: me }]);
    expect(s.step.name).toBe('signin');
    await s.submit(secret);
    expect(adds()).toEqual([{ email: me, name: me, display_name: '', color: null, config: imap(), password: 'pass word', smtp_password: null, oauth_flow: null }]);
    expect(s.step).toMatchObject({ name: 'details', account: { email: me } });
    expect(forgotten).toBe(1);
    expect(s.busy).toBe(false);
  });

  it('objects to what is no address, and to an account that is here already', async () => {
    await go('robin');
    expect(s.note).toEqual({ type: 'invalid' });
    s.setAddress('robin@');
    expect(s.note).toBeNull();
    b.have = [account(1, me)];
    await go('ROBIN@Okafor.example');
    expect(s.note).toMatchObject({ type: 'exists', account: { id: 1 } });
    expect(b.calls).toEqual([]);
    expect(s.step.name).toBe('address');
  });

  it('asks once whether another domain is meant, or whether the end is missing', async () => {
    await go('robin@gmial.com');
    expect(s.note).toEqual({ type: 'meant', email: 'robin@gmail.com' });
    await go('robin@gmail');
    expect(s.note).toEqual({ type: 'meant', email: 'robin@gmail.com' });
    await go('robin@nas');
    expect(s.note).toEqual({ type: 'short', domain: 'nas' });
    expect(b.calls).toEqual([]);
    await s.start();
    expect(b.sent('accounts.discover')).toEqual([{ email: 'robin@nas' }]);
  });
  it('asks in the form as well, unless it was answered already', async () => {
    s.byHand();
    s.setAddress('robin@gmial.com');
    s.edit({ ...s.servers, imap: { ...s.servers.imap, host: 'imap.gmail.com' }, smtp: { ...s.servers.smtp, host: 'smtp.gmail.com' } });
    await s.submit(secret);
    expect(s.note).toEqual({ type: 'meant', email: 'robin@gmail.com' });
    expect(adds()).toEqual([]);
    await s.submit(secret);
    expect(adds()).toHaveLength(1);
  });

  it('says whether nothing was found or nobody could be asked', async () => {
    b.found = { provider: 'okafor.example', candidates: [] };
    await go();
    expect(s.step).toEqual({ name: 'lost', error: null });
    b.fail('accounts.discover', err('network'));
    await s.start();
    expect(s.step).toMatchObject({ name: 'lost', error: { kind: 'network' } });
    expect(s.canGoBack).toBe(false);
    s.byHand();
    expect(s.step.name).toBe('manual');
    expect(s.servers.username).toBe(me);
    s.back();
    expect(s.step.name).toBe('address');
    expect(s.typed).toBe(me);
  });

  it('says it of a provider that lets no program in, and takes the engine’s word for what is no address', async () => {
    b.fail('accounts.discover', err('unsupported'), err('invalid'));
    await go();
    expect(s.step).toMatchObject({ name: 'lost', error: { kind: 'unsupported' } });
    await s.start();
    expect(s.step.name).toBe('address');
    expect(s.note).toEqual({ type: 'invalid' });
  });

  it('no longer says that nothing was found when the address is changed', async () => {
    b.found = { provider: 'okafor.example', candidates: [] };
    await go();
    s.setAddress('robin@okafor.exampl');
    expect(s.step.name).toBe('address');
  });

  it('ignores the answer to a search that was cancelled', async () => {
    b.hold = true;
    const looking = go();
    expect(s.step.name).toBe('looking');
    s.back();
    expect(s.step.name).toBe('address');
    b.release();
    await looking;
    expect(s.step.name).toBe('address');
    expect(s.candidates).toEqual([]);
  });

  it('forgets everything about one address when another is entered', async () => {
    await go();
    s.back();
    await s.start();
    expect(forgotten).toBe(0);
    s.back();
    s.setAddress('dana@oldharbour.example');
    await s.start();
    expect(forgotten).toBe(1);
    expect(s.servers.username).toBe('dana@oldharbour.example');
  });
  it('keeps the password when only the name before the @ had a mistake', async () => {
    await go('robn@okafor.example');
    s.setUsername('OKAFOR\\robin');
    s.back();
    s.setAddress(me);
    await s.start();
    expect(forgotten).toBe(0);
    await s.submit(secret);
    expect(adds()[0]).toMatchObject({ email: me, config: { incoming: { server: { username: 'OKAFOR\\robin' } } } });
  });
  it('forgets a password when the form is left with another domain than it was opened with', async () => {
    await go();
    s.byHand();
    s.setAddress('dana@elsewhere.example');
    expect(forgotten).toBe(0);
    s.back();
    // Otherwise it would be filled in already on the page of the other provider.
    expect(forgotten).toBe(1);
    s.setAddress('dana@elsewhere.example');
    await s.start();
    expect(forgotten).toBe(1);

    // The first address in a form is no other one, and neither is one that was used in it.
    s = make();
    s.byHand();
    s.setAddress(me);
    s.back();
    await s.start();
    s.byHand();
    s.setAddress('dana@oldharbour.example');
    b.fail('accounts.add', err('auth', { server: 'incoming' }));
    await s.submit(secret);
    await s.confirmHosts(secret);
    expect(adds()).toHaveLength(1);
    s.back();
    expect(forgotten).toBe(1);
  });

  it('does not use what was found for one address with another that was entered in the form', async () => {
    await go();
    s.byHand();
    s.setAddress('dana@elsewhere.example');
    s.back();
    expect(s.step.name).toBe('address');
    expect(s.typed).toBe('dana@elsewhere.example');
    b.fail('accounts.discover', err('network'));
    await s.start();
    s.byHand();
    expect(s.servers).toEqual(blank('dana@elsewhere.example'));
  });
  it('does go back to what was found when the address is the same again', async () => {
    await go();
    s.byHand();
    s.setAddress('dana@elsewhere.example');
    s.setAddress(me);
    s.back();
    expect(s.step.name).toBe('signin');
  });
  it('starts the form with the way that works, not with the one that needs a registration', async () => {
    b.found = { provider: 'Google', candidates: [candidate(imap(google), { needs_client_id: true }), candidate(imap({ type: 'app_password' }))] };
    await go();
    s.back();
    s.byHand();
    expect(s.signIn).toEqual({ type: 'app_password' });
  });
});

describe('the user name', () => {
  it('can be another one than was found, for every server and every way to sign in', async () => {
    b.found.candidates = [candidate({ ...imap(), incoming: { protocol: 'imap', server: { host: 'imap.okafor.example', port: 993, tls: 'implicit', username: 'robin', auth: 'auto' } } }), candidate(jmap)];
    await go();
    s.setUsername(' r.okafor ');
    expect(s.draft?.username).toBe(' r.okafor ');
    b.fail('accounts.add', err('network'));
    await s.submit(secret);
    expect(adds()[0]!.config).toMatchObject({ incoming: { server: { username: 'r.okafor' } }, outgoing: { server: { username: 'r.okafor' } }, sieve: { username: 'r.okafor' } });
    s.choose(s.candidates[1]!);
    s.byHand();
    expect([s.servers.username, s.servers.smtpUsername, s.servers.sieveUsername]).toEqual(['r.okafor', 'r.okafor', 'r.okafor']);
    // What is typed there counts on the way back, too, and an empty line means the one that was found.
    s.edit({ ...s.servers, username: 'someone' });
    s.back();
    expect(s.username).toBe('someone');
    s.setUsername(' ');
    b.fail('accounts.add', err('network'));
    await s.submit({ ...noSecrets, token: 't' });
    expect(adds()[1]!.config).toEqual(jmap);
  });
  it('goes with the address if it is the same', async () => {
    await go();
    s.setUsername(me);
    s.back();
    s.setAddress('dana@okafor.example');
    await s.start();
    expect(s.username).toBe('dana@okafor.example');
    s.byHand();
    s.edit({ ...s.servers, username: 'dana' });
    s.setAddress('kofi@okafor.example');
    expect([s.username, s.servers.username]).toEqual(['kofi', 'kofi']);
  });
  it('is asked for once a password was refused, but not with an app password', async () => {
    b.fail('accounts.add', err('auth', { server: 'incoming' }));
    await go();
    expect(s.named).toBe(false);
    await s.submit(secret);
    expect(s.named).toBe(true);
    b.found = { provider: 'Google', candidates: [candidate(imap({ type: 'app_password' }))] };
    b.fail('accounts.add', err('auth', { server: 'incoming' }));
    await go('robin@gmail.com');
    await s.submit(secret);
    expect(s.named).toBe(false);
    expect(s.problem?.at).toBe('password');
  });
});

describe('a provider that does not know this build', () => {
  const app = candidate(imap({ type: 'app_password' }, 'google.example'));
  beforeEach(() => { b.found = { provider: 'Google', candidates: [candidate(imap(google, 'google.example'), { needs_client_id: true }), app] }; });

  it('starts with the way that works', async () => {
    await go();
    expect(s.step.name).toBe('signin');
    expect(s.candidate).toEqual(app);
    await s.submit({ ...noSecrets, password: ' abcd efgh ' });
    expect(adds()[0]!.password).toBe('abcdefgh');
  });

  it('signs in with a client id of one’s own', async () => {
    await go();
    s.choose(s.candidates[0]!);
    expect(s.step).toEqual({ name: 'client', provider: { type: 'google' } });
    const client: OAuthClient = { provider: { type: 'google' }, client_id: 'mine', client_secret: null };
    void s.saveClient(client, noSecrets);
    await settled();
    expect(b.own).toEqual([client]);
    expect(s.step.name).toBe('browser');
    expect(s.browser.url).toBe('https://login.example/1');
    b.answer('f1');
    await settled();
    expect(adds()[0]).toMatchObject({ password: null, oauth_flow: 'f1', config: { sign_in: google } });
    expect(s.step.name).toBe('details');
    // An app password may have been typed before.
    expect(forgotten).toBe(1);
  });
  it('signs nobody in who went back while the client id was saved', async () => {
    await go();
    s.choose(s.candidates[0]!);
    b.hold = 'settings.set';
    const saving = s.saveClient({ provider: { type: 'google' }, client_id: 'mine', client_secret: null }, secret);
    s.back();
    b.release();
    await saving;
    expect(s.step.name).toBe('signin');
    expect(s.candidate).toEqual(app);
    expect([b.sent('accounts.oauth_start'), adds(), s.problem]).toEqual([[], [], null]);
    // It was saved all the same, and works from now on.
    expect(b.own).toHaveLength(1);
    expect(s.candidates[0]!.needs_client_id).toBe(false);
  });

  it('offers nothing that was found for another address than the form has now', async () => {
    await go();
    s.byHand();
    s.setAddress('dana@elsewhere.example');
    s.editClient({ type: 'google' });
    // Otherwise “Use an app password” would lead to the servers of the first address.
    expect([s.candidates, s.provider]).toEqual([[], '']);
    s.back();
    s.setAddress(me);
    expect(s.candidates).toHaveLength(2);
  });

  it('goes back the way it came', async () => {
    await go();
    s.choose(s.candidates[0]!);
    void s.saveClient({ provider: { type: 'google' }, client_id: 'mine', client_secret: null }, noSecrets);
    await settled();
    s.back();
    expect(s.step.name).toBe('signin');
    expect(s.candidate?.config.sign_in).toEqual(google);
    expect(b.sent('accounts.oauth_cancel')).toEqual([{ flow: 'f1' }]);
    s.back();
    expect(s.candidate).toEqual(app);
    s.back();
    expect(s.step.name).toBe('address');
  });

  it('asks for the client id at once if there is no other way', async () => {
    b.found = { provider: 'Outlook', candidates: [candidate(graph, { needs_client_id: true })] };
    await go();
    expect(s.step).toEqual({ name: 'client', provider: { type: 'microsoft' } });
    b.fail('settings.set', err('storage'));
    await s.saveClient({ provider: { type: 'microsoft' }, client_id: 'x', client_secret: null }, noSecrets);
    expect(s.step.name).toBe('client');
    expect(s.problem?.text).toBe('(storage).');
    s.back();
    expect(s.step.name).toBe('address');
  });

  it('replaces a client id that turned out to be wrong', async () => {
    b.own = [{ provider: { type: 'google' }, client_id: 'wrong', client_secret: null }, { provider: { type: 'yahoo' }, client_id: 'y', client_secret: null }];
    b.found = { provider: 'Google', candidates: [candidate(imap(google))] };
    await go();
    void s.submit(noSecrets);
    await settled();
    s.back();
    s.editClient({ type: 'google' });
    void s.saveClient({ provider: { type: 'google' }, client_id: 'right', client_secret: null }, noSecrets);
    await settled();
    expect(b.own.map((c) => c.client_id)).toEqual(['y', 'right']);
    s.back();
    s.back();
    expect(s.step.name).toBe('address');
  });
});

describe('signing in through the browser', () => {
  beforeEach(() => { b.found = { provider: 'Google', candidates: [candidate(imap(google))] }; });

  it('says why it did not work', async () => {
    await go();
    void s.submit(noSecrets);
    await settled();
    b.answer('f1', err('auth', { detail: 'access_denied' }));
    await settled();
    expect(s.step.name).toBe('signin');
    expect(s.problem).toMatchObject({ at: null, text: 'Google did not give Postrider access to your mail.', detail: '(auth)\naccess_denied' });
  });

  it('does not send the user to the browser twice because of the network', async () => {
    await go();
    b.fail('accounts.add', err('network', { server: 'incoming' }), err('auth', { server: 'incoming' }));
    void s.submit(noSecrets);
    await settled();
    b.answer('f1');
    await settled();
    expect(s.problem?.text).toMatch(/^imap\.okafor\.example cannot be used right now/);
    await s.submit(noSecrets);
    expect(adds().map((a) => a.oauth_flow)).toEqual(['f1', 'f1']);
    void s.submit(noSecrets);
    await settled();
    expect(s.step.name).toBe('browser');
    expect(s.browser.url).toBe('https://login.example/2');
  });

  it('opens the browser again if the permission from before is too old by now', async () => {
    await go();
    b.fail('accounts.add', err('timeout', { server: 'incoming' }), err('state_expired'));
    void s.submit(noSecrets);
    await settled();
    b.answer('f1');
    await settled();
    void s.submit(noSecrets);
    await settled();
    expect(s.step.name).toBe('browser');
    expect(s.problem).toBeNull();
    b.answer('f2');
    await settled();
    expect(s.step.name).toBe('details');
    expect(adds().map((a) => a.oauth_flow)).toEqual(['f1', 'f1', 'f2']);
    // The last one belongs to the account now.
    expect(b.sent('accounts.oauth_cancel')).toEqual([{ flow: 'f1' }]);
  });

  it('gives back a permission that is not used after all', async () => {
    b.found.candidates = [candidate(imap(google)), candidate(imap({ type: 'app_password' }))];
    const grant = async (flow: string) => {
      await go();
      b.fail('accounts.add', err('network', { server: 'incoming' }));
      void s.submit(noSecrets);
      await settled();
      b.answer(flow);
      await settled();
      expect(s.step.name).toBe('signin');
    };
    const given = () => b.sent<{ flow: string }>('accounts.oauth_cancel').map((c) => c.flow);
    await grant('f1');
    s.dispose();
    expect(given()).toEqual(['f1']);
    s = make();
    await grant('f2');
    s.back();
    await go('dana@okafor.example');
    expect(given()).toEqual(['f1', 'f2']);
    await grant('f3');
    s.choose(s.candidates[1]!);
    await s.submit(secret);
    expect(s.step.name).toBe('details');
    expect(given()).toEqual(['f1', 'f2', 'f3']);
  });

  it('offers a client id before the attempt if a provider chosen by hand does not know this build', async () => {
    b.known = ['microsoft'];
    await go();
    s.byHand();
    await s.submit(noSecrets);
    expect(s.step).toEqual({ name: 'client', provider: { type: 'google' } });
    expect(b.sent('accounts.oauth_start')).toEqual([]);
    s.back();
    expect(s.step.name).toBe('manual');
    // With one of their own there is nothing to ask for.
    b.own = [{ provider: { type: 'google' }, client_id: 'mine', client_secret: null }];
    void s.submit(noSecrets);
    await settled();
    expect(s.browser.url).toBe('https://login.example/1');
  });
  it('offers it as well where only the attempt can tell', async () => {
    const own: SignIn = { type: 'oauth', provider: { type: 'custom', issuer: 'https://login.okafor.example' } };
    b.found = { provider: 'okafor.example', candidates: [candidate(imap(own))] };
    await go();
    b.fail('accounts.oauth_start', err('invalid', { message: 'This provider wants a client ID, and there is none in the settings' }), err('unsupported', { message: 'The sign-in service does not support PKCE' }));
    await s.submit(noSecrets);
    expect(s.step).toEqual({ name: 'client', provider: { type: 'custom', issuer: 'https://login.okafor.example' } });
    s.back();
    await s.submit(noSecrets);
    expect(s.step.name).toBe('signin');
    expect(s.problem?.text).toBe('The sign-in service does not support PKCE.');
  });
  it('goes on if nobody can say whether this build is known', async () => {
    b.fail('accounts.oauth_providers', err('internal'));
    await go();
    void s.submit(noSecrets);
    await settled();
    expect(s.browser.url).toBe('https://login.example/1');
  });
  it('opens no browser for somebody who went back while that was asked', async () => {
    await go();
    b.hold = 'accounts.oauth_providers';
    const asking = s.submit(noSecrets);
    expect(s.step.name).toBe('browser');
    s.back();
    b.release();
    await asking;
    expect(s.step.name).toBe('signin');
    expect(b.sent('accounts.oauth_start')).toEqual([]);
  });
  it('sends no password for sending that was typed for another way to sign in', async () => {
    b.found.candidates = [candidate(imap({ type: 'app_password' })), candidate(imap(google))];
    await go();
    s.separate = true;
    s.choose(s.candidates[1]!);
    void s.submit({ ...secret, sending: 'other' });
    await settled();
    b.answer('f1');
    await settled();
    expect(adds()[0]).toMatchObject({ password: null, smtp_password: null, oauth_flow: 'f1' });
  });

  it('does not take the wrong person for a missing client id', async () => {
    await go();
    void s.submit(noSecrets);
    await settled();
    b.answer('f1', err('invalid', { message: 'You signed in as dana@x.example, not as robin@okafor.example.' }));
    await settled();
    expect(s.step.name).toBe('signin');
    expect(s.problem?.text).toBe('You signed in as dana@x.example, not as robin@okafor.example.');
  });

  it('cancels when the setup is closed', async () => {
    await go();
    void s.submit(noSecrets);
    await settled();
    s.dispose();
    expect(b.sent('accounts.oauth_cancel')).toEqual([{ flow: 'f1' }]);
    b.answer('f1');
    await settled();
    expect(adds()).toEqual([]);
  });
});

describe('questions before a password is sent', () => {
  it('names hosts that nothing vouches for, once', async () => {
    b.found.candidates = [candidate(imap({ type: 'password' }, 'cheaphost.example'), { unverified_hosts: ['imap.cheaphost.example'] })];
    b.fail('accounts.add', err('auth', { server: 'incoming' }));
    await go();
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.cheaphost.example'] });
    expect(adds()).toEqual([]);
    s.back();
    expect(s.step.name).toBe('signin');
    await s.submit(secret);
    await s.confirmHosts(secret);
    expect(adds()).toHaveLength(1);
    expect(s.problem?.at).toBe('password');
    await s.submit(secret);
    expect(s.step.name).toBe('details');
  });

  it('asks again for another domain, and for another host', async () => {
    const strange = (host: string) => candidate(imap({ type: 'password' }, host), { unverified_hosts: [`IMAP.${host}.`] });
    b.found.candidates = [strange('cheaphost.example')];
    await go();
    await s.submit(secret);
    await s.confirmHosts(secret);
    await s.save('another');
    await go('dana@oldharbour.example');
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.cheaphost.example'] });
    await s.confirmHosts(secret);
    await s.save('another');
    b.found.candidates = [strange('other.example')];
    await go('robin.okafor@oldharbour.example');
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.other.example'] });
    expect(adds()).toHaveLength(2);
  });

  it('knows a host in the form however its name is written', async () => {
    b.found.candidates = [candidate(imap({ type: 'password' }, 'BÜCHER.example'), { unverified_hosts: ['imap.xn--bcher-kva.example.', 'smtp.Bücher.example'] })];
    await go();
    s.byHand();
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.xn--bcher-kva.example', 'smtp.xn--bcher-kva.example'] });
  });

  it('asks about every server that was found for another domain than the form has now', async () => {
    await go();
    s.byHand();
    s.setAddress('dana@elsewhere.example');
    s.edit({ ...s.servers, smtp: { ...s.servers.smtp, host: 'smtp.elsewhere.example' } });
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.okafor.example'] });
    expect(adds()).toEqual([]);
  });

  it('remembers where a server in the form comes from, whatever was looked up since', async () => {
    const strange = candidate(imap({ type: 'password' }, 'cheaphost.example'), { unverified_hosts: ['imap.cheaphost.example'] });
    b.found.candidates = [strange];
    await go();
    s.byHand();
    // Something was changed, so the form stays as it is.
    s.edit({ ...s.servers, filters: false });
    s.back();
    s.back();
    s.setAddress('dana@okafor.example');
    s.byHand();
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.cheaphost.example'] });

    // The page was left, and the user has come back.
    s = make(false, s.draft);
    s.byHand();
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.cheaphost.example'] });

    // Another domain, for which something else is found.
    s.back();
    s.setAddress('dana@elsewhere.example');
    s.back();
    b.found.candidates = [candidate(imap({ type: 'password' }, 'elsewhere.example'))];
    await s.start();
    s.byHand();
    expect(s.servers.imap.host).toBe('imap.cheaphost.example');
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['imap.cheaphost.example', 'smtp.cheaphost.example'] });
    expect(adds()).toEqual([]);
  });

  it('asks in the form as well, but not about a server that somebody typed instead', async () => {
    b.found.candidates = [candidate(imap({ type: 'password' }, 'cheaphost.example'), { unverified_hosts: ['imap.cheaphost.example', 'smtp.cheaphost.example'] })];
    await go();
    s.byHand();
    s.edit({ ...s.servers, filters: false, imap: { ...s.servers.imap, host: 'mail.okafor.example' } });
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'hosts', hosts: ['smtp.cheaphost.example'] });
  });

  it('makes an exception for a certificate only when told to, and goes on by itself', async () => {
    const certificate = selfSigned;
    b.fail('accounts.add', err('certificate', { certificate, server: 'incoming' }));
    await go();
    await s.submit(secret);
    expect(s.step).toEqual({ name: 'certificate', certificate, known: null });
    expect(b.sent('accounts.trust_certificate')).toEqual([]);
    s.back();
    expect(s.step.name).toBe('signin');
    b.fail('accounts.add', err('certificate', { certificate, server: 'incoming' }));
    await s.submit(secret);
    await s.trust(secret);
    expect(b.sent('accounts.trust_certificate')).toEqual([{ host: 'imap.okafor.example', port: 993, sha256: 'ab', trusted: true }]);
    expect(adds()).toHaveLength(3);
    expect(s.step.name).toBe('details');
  });

  it('stays with the certificate if the exception is refused', async () => {
    b.fail('accounts.add', err('certificate', { certificate: selfSigned }));
    b.fail('accounts.trust_certificate', err('permission'));
    await go();
    await s.submit(secret);
    await s.trust(secret);
    expect(s.step.name).toBe('certificate');
    expect(s.problem?.text).toBe('(permission).');
    expect(s.busy).toBe(false);
  });
  it('makes no exception where the engine allows none', async () => {
    b.fail('accounts.add', err('certificate', { certificate: { ...selfSigned, can_trust: false } }));
    await go();
    await s.submit(secret);
    await s.trust(secret);
    expect(b.sent('accounts.trust_certificate')).toEqual([]);
    expect(adds()).toHaveLength(1);
  });
  it('knows a certificate again that was accepted for another server', async () => {
    const other = { ...selfSigned, host: 'smtp.okafor.example', port: 465 };
    b.fail('accounts.add', err('certificate', { certificate: selfSigned }), err('certificate', { certificate: other }), err('certificate', { certificate: { ...other, sha256: 'cd' } }));
    await go();
    await s.submit(secret);
    await s.trust(secret);
    // It is a question of its own all the same.
    expect(s.step).toEqual({ name: 'certificate', certificate: other, known: selfSigned });
    expect(b.sent('accounts.trust_certificate')).toHaveLength(1);
    await s.trust(secret);
    expect(s.step).toMatchObject({ name: 'certificate', certificate: { sha256: 'cd' }, known: null });
  });
  it.each(['back', 'cancel', 'dispose'] as const)('takes the exception back and sends no password after %s', async (how) => {
    b.fail('accounts.add', err('certificate', { certificate: selfSigned }));
    await go();
    await s.submit(secret);
    b.hold = 'accounts.trust_certificate';
    const trusting = s.trust(secret);
    s[how]();
    b.release();
    await trusting;
    await settled();
    expect(adds()).toHaveLength(1);
    expect(b.sent<{ trusted: boolean }>('accounts.trust_certificate').map((c) => c.trusted)).toEqual([true, false]);
    expect(s.step.name).toBe(how === 'dispose' ? 'certificate' : 'signin');
  });
});

describe('a refusal', () => {
  it('asks for a second password if the server for sending refuses, and keeps the first', async () => {
    b.fail('accounts.add', err('auth', { server: 'outgoing' }));
    await go();
    await s.submit(secret);
    expect(s.separate).toBe(true);
    expect(s.problem?.at).toBe('smtp_password');
    expect(forgotten).toBe(0);
    await s.submit({ ...secret, sending: 'other one' });
    expect(adds()[1]).toMatchObject({ password: 'pass word', smtp_password: 'other one' });
  });
  it('leaves an ordinary password for sending alone when receiving takes a token', async () => {
    b.found.candidates = [candidate({ ...jmap, outgoing: imap().outgoing })];
    b.fail('accounts.add', err('auth', { server: 'outgoing' }));
    await go();
    await s.submit({ ...noSecrets, token: ' fmu1 x ' });
    await s.submit({ ...noSecrets, token: ' fmu1 x ', sending: 'two words' });
    expect(adds()[1]).toMatchObject({ password: 'fmu1x', smtp_password: 'two words' });
  });

  it('can go on without filters', async () => {
    b.fail('accounts.add', err('auth', { server: 'filters' }));
    await go();
    await s.submit(secret);
    expect(s.problem?.part).toBe('filters');
    b.fail('accounts.add', err('network', { server: 'outgoing' }));
    await s.withoutFilters(secret);
    expect(adds()[1]!.config.sieve).toBeNull();
    // They stay off in the form, until somebody switches them on again.
    s.byHand();
    expect(s.servers.filters).toBe(false);
    s.edit({ ...s.servers, filters: true });
    await s.submit(secret);
    expect(adds()[2]!.config.sieve).not.toBeNull();
    expect(s.step.name).toBe('details');
  });

  it('wants a password before it asks anybody', async () => {
    await go();
    await s.submit(noSecrets);
    expect(s.problem).toMatchObject({ at: 'password', text: 'Enter the password.' });
    expect(adds()).toEqual([]);
    expect(s.refused).toBe(1);
  });

  it('opens the form at the field it is about', async () => {
    b.fail('accounts.add', err('timeout', { server: 'outgoing' }));
    await go();
    await s.submit(secret);
    s.byHand();
    expect(s.errors['outgoing.port']).toMatch(/smtp.okafor.example.*does not answer/);
    s.edit({ ...s.servers, smtp: { ...s.servers.smtp, port: '587' } });
    expect(s.errors).toEqual({});
  });
});

describe('by hand', () => {
  it('points out everything that is missing at once, but not before the first try', async () => {
    s.byHand();
    expect(s.errors).toEqual({});
    await s.submit(noSecrets);
    expect(s.note).toEqual({ type: 'invalid' });
    expect(Object.keys(s.errors)).toEqual(['incoming.host', 'incoming.username', 'outgoing.host']);
    expect(s.problem?.at).toBe('password');
    expect(b.calls).toEqual([]);
  });

  it('starts from what was found, and lets the user name follow the address', async () => {
    await go();
    s.byHand();
    expect(s.servers.imap.host).toBe('imap.okafor.example');
    s.setAddress('r.okafor@okafor.example');
    expect(s.servers.username).toBe('r.okafor@okafor.example');
    s.edit({ ...s.servers, protocol: 'pop3', pop3: { host: 'pop.okafor.example', port: '995', tls: 'implicit', auth: 'auto' }, keep: 'days', days: '30' });
    await s.submit(secret);
    expect(adds()[0]).toMatchObject({ email: 'r.okafor@okafor.example', config: { incoming: { protocol: 'pop3', keep_days: 30, server: { host: 'pop.okafor.example', port: 995 } }, sieve: { host: 'imap.okafor.example', username: 'r.okafor@okafor.example' } } });
  });

  it('keeps what was typed when going back and forth', async () => {
    await go();
    s.byHand();
    s.edit({ ...s.servers, imap: { ...s.servers.imap, host: 'typed.okafor.example' } });
    s.back();
    expect(s.step.name).toBe('signin');
    s.byHand();
    expect(s.servers.imap.host).toBe('typed.okafor.example');
    s.back();
    s.back();
    await go('robin@elsewhere.example');
    s.byHand();
    expect(s.servers.imap.host).not.toBe('typed.okafor.example');
  });

  it('says at once that a password needs encryption', () => {
    s.byHand();
    s.edit({ ...blank(me), imap: { host: 'mail.okafor.example', port: '143', tls: 'none', auth: 'auto' } });
    expect(Object.keys(s.errors)).toEqual(['incoming.tls']);
  });
});

describe('Proton Mail, through Bridge', () => {
  const own = 'CN=127.0.0.1,OU=Proton Mail,O=Proton AG,C=CH';
  const certificate: CertificateProblem = { host: '127.0.0.1', port: 1143, sha256: 'ab', subject: own, issuer: own, not_after: 9e9, reason: 'self-signed certificate', can_trust: true };
  const nobody: BridgeSearch = { imap: null, smtp: null, certificate: null, other: null };
  const running: BridgeSearch = { imap: { port: 1143, tls: 'start_tls' }, smtp: { port: 1025, tls: 'start_tls' }, certificate, other: null };
  const config = (email: string, imap = 1143, smtp = 1025, tls: TlsMode = 'start_tls'): AccountConfig => {
    const server = (port: number) => ({ host: '127.0.0.1', port, tls, username: email, auth: 'auto' as const });
    return { incoming: { protocol: 'imap', server: server(imap) }, outgoing: { protocol: 'smtp', server: server(smtp) }, sieve: null, sign_in: { type: 'password' } };
  };
  const robin = 'robin@proton.me';
  beforeEach(() => { b.bridge = running; });

  it('needs an address and a password, and accepts the certificate that Bridge has made before it sends them', async () => {
    s.toBridge();
    await settled();
    expect(b.sent('accounts.find_bridge')).toEqual([{ imap_port: null, smtp_port: null }]);
    expect(s.acceptsBridge).toBe(true);
    s.setAddress(robin);
    await s.submit({ ...noSecrets, password: ' x5Zq ' });
    expect(b.calls.slice(-2).map((c) => c.method)).toEqual(['accounts.trust_certificate', 'accounts.add']);
    expect(b.sent('accounts.trust_certificate')).toEqual([{ host: '127.0.0.1', port: 1143, sha256: 'ab', trusted: true }]);
    expect(adds()).toMatchObject([{ email: robin, password: 'x5Zq', config: config(robin) }]);
    expect(s.step.name).toBe('details');
  });

  it.each([robin, 'robin@okafor.example'])('is where %s leads if its mail is at Proton', async (email) => {
    b.found = { provider: 'Proton Mail', candidates: [candidate(config(email))] };
    await go(email);
    await settled();
    expect(s.step.name).toBe('bridge');
    s.back();
    expect(s.step.name).toBe('address');
    expect(s.typed).toBe(email);
  });

  it('waits until Bridge is there, and looks at the ports that were typed', async () => {
    b.bridge = { ...nobody, other: { port: 1143, name: 'DavMail' } };
    s.toBridge();
    await settled();
    expect(s.bridged).toBeNull();
    s.setAddress(robin);
    await s.submit(secret);
    expect(adds()).toEqual([]);
    s.setPorts({ imap: '99999', smtp: '' });
    await s.look();
    expect(s.badPorts).toEqual({ imap: true, smtp: false });
    s.setPorts({ imap: ' 2143 ', smtp: '2025' });
    b.bridge = { imap: { port: 2143, tls: 'implicit' }, smtp: { port: 2025, tls: 'implicit' }, certificate: null, other: null };
    await s.look();
    expect(b.sent('accounts.find_bridge')).toEqual([{ imap_port: null, smtp_port: null }, { imap_port: 2143, smtp_port: 2025 }]);
    await s.submit(secret);
    expect(b.sent('accounts.trust_certificate')).toEqual([]);
    expect(adds()).toMatchObject([{ config: config(robin, 2143, 2025, 'implicit') }]);
  });

  it('does not use an answer about other ports than the ones that are typed now', async () => {
    b.hold = 'accounts.find_bridge';
    s.toBridge();
    await settled();
    s.setPorts({ imap: '2143', smtp: '' });
    b.release();
    await settled();
    expect(s.bridge).toBeNull();
    expect(s.searching).toBe(false);
  });

  it.each<[string, Partial<CertificateProblem>, boolean]>([
    ['is another one than before', { sha256: 'cd' }, true],
    ['was not made by Bridge', { issuer: 'CN=Somebody' }, false],
    ['cannot be accepted', { can_trust: false }, false],
  ])('asks if the certificate %s', async (_, more, before) => {
    if (before) b.have = [{ ...account(1, 'dana@proton.me', config('dana@proton.me')), certificate_exceptions: [certificate] }];
    b.bridge = { ...running, certificate: { ...certificate, ...more } };
    s.toBridge();
    await settled();
    expect(s.acceptsBridge).toBe(false);
    s.setAddress(robin);
    await s.submit(secret);
    expect(s.step).toMatchObject({ name: 'certificate', certificate: more });
    expect(adds()).toEqual([]);
    expect(b.sent('accounts.trust_certificate')).toEqual([]);
    await s.trust(secret);
    expect(adds()).toHaveLength(more.can_trust === false ? 0 : 1);
  });

  it('says whose password was refused, and does not accept the certificate twice', async () => {
    b.fail('accounts.add', err('auth', { message: 'The server did not accept the user name or password', server: 'incoming' }));
    s.toBridge();
    await settled();
    s.setAddress(robin);
    await s.submit(secret);
    expect(s.step.name).toBe('bridge');
    expect(s.problem).toMatchObject({ at: 'password', text: 'Proton Mail Bridge did not accept this password.' });
    await s.submit(secret);
    expect(b.sent('accounts.trust_certificate')).toHaveLength(1);
    expect(s.step.name).toBe('details');
  });

  it('waits for Bridge again if it was closed meanwhile', async () => {
    b.fail('accounts.add', err('network', { message: '127.0.0.1 refused the connection on port 1143', server: 'incoming' }));
    s.toBridge();
    await settled();
    s.setAddress(robin);
    b.bridge = nobody;
    await s.submit(secret);
    await settled();
    expect(s.step.name).toBe('bridge');
    expect(s.bridged).toBeNull();
    expect(s.problem).toBeNull();
  });

  it('objects to an address that is here already, and to none', async () => {
    b.have = [account(1, robin)];
    s.toBridge();
    await settled();
    await s.submit(secret);
    expect(s.note).toEqual({ type: 'invalid' });
    s.setAddress(robin);
    await s.submit(secret);
    expect(s.note).toMatchObject({ type: 'exists' });
    expect(adds()).toEqual([]);
  });

  it('takes along to the form what was found', async () => {
    b.bridge = { ...nobody, other: { port: 1144, name: 'DavMail' } };
    s.toBridge();
    await settled();
    s.byHand();
    expect(s.servers).toMatchObject({ imap: { host: '127.0.0.1', port: '1144', tls: 'none' }, smtp: { host: '127.0.0.1', port: '1025', tls: 'none' } });
    s.back();
    expect(s.step.name).toBe('bridge');
    b.bridge = running;
    await s.look();
    s.byHand();
    expect(s.servers.imap).toMatchObject({ port: '1143', tls: 'start_tls' });
  });
});

describe('cancelling', () => {
  const calledOff = () => b.sent('accounts.cancel_setup').length;

  it('ends what the engine is doing, and only that', async () => {
    b.hold = 'accounts.discover';
    void go();
    s.back();
    expect(calledOff()).toBe(1);
    b.release();
    await go();
    s.back();
    s.back();
    await go();
    expect(calledOff()).toBe(1);
    b.hold = 'accounts.add';
    void s.submit(secret);
    s.cancel();
    expect(calledOff()).toBe(2);
    void s.submit(secret);
    s.back();
    expect(calledOff()).toBe(3);
    // A search is of no use to somebody who has left. An account is.
    b.release();
    s = make();
    b.hold = true;
    void go();
    s.dispose();
    expect(calledOff()).toBe(4);
    b.release();
    s = make();
    await go('dana@okafor.example');
    b.hold = 'accounts.add';
    void s.submit(secret);
    s.dispose();
    expect(calledOff()).toBe(4);
  });
  it('is no news to the one who did it, but to somebody whose account it was', async () => {
    const left = async (first: () => void) => {
      s = make();
      await go();
      b.hold = 'accounts.add';
      b.fail('accounts.add', err('cancelled'));
      const adding = s.submit(secret);
      first();
      s.dispose();
      b.release();
      await adding;
    };
    await left(() => s.cancel());
    expect(b.lateNews).toEqual([]);
    // Something else has ended it.
    await left(() => {});
    expect(b.lateNews).toEqual([`${me}: cancelled`]);
  });
  it('stops waiting and stays at the form, with everything that was typed', async () => {
    await go();
    expect(s.waiting).toBe(false);
    b.hold = true;
    b.fail('accounts.add', err('auth'));
    const adding = s.submit(secret);
    expect(s.waiting).toBe(true);
    s.cancel();
    expect(s.busy).toBe(false);
    expect(s.step.name).toBe('signin');
    b.release();
    await adding;
    // Nobody waits for the answer any more.
    expect(s.problem).toBeNull();
    expect(forgotten).toBe(0);
    await s.submit(secret);
    expect(s.step.name).toBe('details');
  });
  it('leads from the browser back to the form', async () => {
    b.found = { provider: 'Google', candidates: [candidate(imap(google))] };
    await go();
    void s.submit(noSecrets);
    await settled();
    b.hold = 'accounts.add';
    b.answer('f1');
    await settled();
    expect(s.step.name).toBe('browser');
    s.cancel();
    expect(s.step.name).toBe('signin');
    b.release();
  });
});

describe('an answer that comes late', () => {
  it('shows the account if it is still the one that is being set up', async () => {
    await go();
    b.hold = true;
    const adding = s.submit(secret);
    s.back();
    expect(s.busy).toBe(false);
    b.release();
    await adding;
    expect(s.step.name).toBe('details');
  });
  it('is mentioned if the user has gone on', async () => {
    await go();
    b.hold = true;
    const adding = s.submit(secret);
    s.back();
    s.setAddress('dana@oldharbour.example');
    b.release();
    await adding;
    expect(b.lateNews).toEqual([`${me}: added`]);
    expect(s.step.name).toBe('address');
  });
  it('is mentioned if the setup was left, whatever it is', async () => {
    await go();
    b.hold = true;
    b.fail('accounts.add', err('auth'));
    const adding = s.submit(secret);
    s.dispose();
    b.release();
    await adding;
    expect(b.lateNews).toEqual([`${me}: auth`]);
  });
});

describe('after the account exists', () => {
  it('saves name and colour, and is finished', async () => {
    await go();
    await s.submit(secret);
    expect(s.canGoBack).toBe(false);
    s.name = ' Robin Okafor ';
    s.color = '#8e4fb0';
    await s.save('on');
    expect(b.sent('identities.save')).toMatchObject([{ id: 10, name: 'Robin Okafor', email: me }]);
    expect(b.sent('accounts.update')).toMatchObject([{ account_id: 1, color: '#8e4fb0', name: null, config: null }]);
    expect(finished).toMatchObject([{ id: 1 }]);
  });
  it('sends nothing that did not change, and says what could not be saved', async () => {
    await go();
    await s.submit(secret);
    b.fail('accounts.update', err('storage'));
    s.color = '#8e4fb0';
    await s.save('on');
    expect(s.step.name).toBe('details');
    expect(s.problem?.text).toBe('(storage).');
    s.color = '#000001';
    await s.save('on');
    expect(b.sent('identities.save')).toEqual([]);
    expect(b.sent('accounts.update')).toHaveLength(1);
    expect(finished).toHaveLength(1);
  });
  it('adds it with the name of the person, and leaves the colour to the engine', async () => {
    const other = account(1, 'robin@tidewater.example');
    b.have = [{ ...other, identities: [{ ...other.identities[0]!, name: 'Robin Okafor' }] }];
    await go();
    await s.submit(secret);
    expect(adds()).toMatchObject([{ display_name: 'Robin Okafor', color: null }]);
    expect([s.name, s.color]).toEqual(['Robin Okafor', '#000002']);
  });
  it('has nothing left to save for somebody who changes nothing', async () => {
    await go('robin.okafor@tidewater.example');
    await s.submit(secret);
    expect(s.name).toBe('Robin Okafor');
    await s.save('on');
    expect([b.sent('identities.save'), b.sent('accounts.update')]).toEqual([[], []]);
    expect(finished).toHaveLength(1);
  });
  it('saves what was entered for somebody who goes on through the sidebar, once', async () => {
    await go('robin.okafor@tidewater.example');
    await s.submit(secret);
    s.name = 'Robin O.';
    s.dispose();
    await settled();
    expect(b.sent('identities.save')).toMatchObject([{ name: 'Robin O.' }]);
    expect(b.sent('accounts.update')).toEqual([]);
    expect(finished).toEqual([]);
  });
  it('says so if that fails, and does not open the inbox for somebody who has left', async () => {
    await go('robin.okafor@tidewater.example');
    await s.submit(secret);
    s.name = 'Robin O.';
    b.fail('identities.save', err('storage'));
    s.dispose();
    await settled();
    expect(b.complaints).toEqual(['storage']);

    s = make();
    await go('dana.whitlock@tidewater.example');
    await s.submit(secret);
    s.name = 'Dana W.';
    b.hold = 'identities.save';
    const saving = s.save('on');
    s.dispose();
    b.release();
    await saving;
    expect(finished).toEqual([]);
    expect(b.sent('identities.save')).toHaveLength(2);
  });
  it('takes one account after the other, and ends the first start with the choices', async () => {
    s = make(true);
    expect(s.canGoBack).toBe(false);
    await go();
    await s.submit(secret);
    await s.save('another');
    expect(s.step.name).toBe('address');
    expect(s.typed).toBe('');
    expect(s.candidates).toEqual([]);
    await go('dana@oldharbour.example');
    await s.submit(secret);
    await s.save('on');
    expect(s.step.name).toBe('choices');
    s.finish();
    expect(finished).toMatchObject([{ email: 'dana@oldharbour.example' }]);
  });
  it('lets the user change their mind about another account', async () => {
    s = make(true);
    await go();
    await s.submit(secret);
    await s.save('another');
    expect(s.canGoBack).toBe(true);
    s.back();
    expect(s.step.name).toBe('choices');
  });
  it('goes on where the first start was interrupted', () => {
    b.have = [account(1, me)];
    expect(make(true).step.name).toBe('choices');
    expect(make(false).step.name).toBe('address');
  });
  it('is left from the address if there is something to go to', () => {
    b.have = [account(1, me)];
    s.setAddress('dana@old');
    s.back();
    s.back();
    expect(finished).toEqual([null]);
    expect(s.draft).toBeNull();
  });
});

describe('leaving to look something up', () => {
  const typed = () => ({ ...s.servers, imap: { ...s.servers.imap, host: 'mail.elsewhere.example' } });

  it('goes on with what was typed, also by hand', async () => {
    expect(s.draft).toBeNull();
    b.found = { provider: 'okafor.example', candidates: [] };
    await go();
    expect(s.draft).toMatchObject({ first: false, typed: me, username: null, servers: null });
    s.byHand();
    s.edit(typed());
    const { draft } = s;
    s.dispose();

    s = make(false, draft);
    expect(s.step.name).toBe('address');
    expect(s.typed).toBe(me);
    b.found = { provider: 'okafor.example', candidates: [candidate(imap())] };
    await s.start();
    expect(s.step.name).toBe('signin');
    s.byHand();
    expect(s.servers.imap.host).toBe('mail.elsewhere.example');
    expect(s.servers.username).toBe(me);
  });
  it('knows where the servers belong when another address follows', async () => {
    s.setAddress(me);
    s.byHand();
    s.edit(typed());
    s = make(false, s.draft);
    s.setAddress('dana@elsewhere.example');
    s.byHand();
    expect(s.servers).toEqual(blank('dana@elsewhere.example'));
    // The same if it was changed before the page was left.
    s.edit(typed());
    s.back();
    s.setAddress(me);
    s = make(false, s.draft);
    s.byHand();
    expect(s.servers).toEqual(blank(me));
  });
  it('has nothing to go on with once the account exists', async () => {
    await go();
    const { draft } = s;
    await s.submit(secret);
    expect(s.draft).toBeNull();
    // It was added after the page was left.
    expect(make(false, draft).typed).toBe('');
  });
  it('starts anew after everything was erased', () => {
    s.setAddress(me);
    expect(make(true, s.draft).typed).toBe('');
  });
});
