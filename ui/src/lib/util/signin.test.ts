import { describe, expect, it } from 'vitest';
import type { AccountConfig, ApiError, ErrorKind, SignIn } from '$lib/ipc/client';
import { carry, cleanSecret, cleanSending, explain, explainOAuth, secretLabel, sentence, wantsClient } from './signin';

const me = 'robin@okafor.example';
const server = (host: string, port: number) => ({ host, port, tls: 'implicit' as const, username: me, auth: 'auto' as const });
const imap = (sign_in: SignIn = { type: 'password' }): AccountConfig => ({
  incoming: { protocol: 'imap', server: server('imap.okafor.example', 993) }, outgoing: { protocol: 'smtp', server: server('smtp.okafor.example', 465) },
  sieve: { ...server('sieve.okafor.example', 4190), tls: 'start_tls' }, sign_in,
});
const jmap: AccountConfig = { incoming: { protocol: 'jmap', session_url: 'https://api.okafor.example/session', username: me }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'api_token' } };
const graph: AccountConfig = { incoming: { protocol: 'graph' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'oauth', provider: { type: 'microsoft' } } };
const err = (kind: ErrorKind, more: Partial<ApiError> = {}): ApiError => ({ kind, message: kind === 'auth' ? 'The server did not accept the user name or password' : 'The engine says so.', ...more });

describe('a refused password', () => {
  it('says which server refused, next to the password, with the usual reasons', () => {
    const p = explain(err('auth', { server: 'incoming', detail: '[AUTHENTICATIONFAILED]' }), imap());
    expect(p).toMatchObject({ at: 'password', part: 'incoming', text: 'imap.okafor.example did not accept this password.', detail: 'The server did not accept the user name or password\n[AUTHENTICATIONFAILED]' });
    expect(p.reasons[0]).toMatch(/app password/);
    expect(p.reasons[1]).toMatch(/IMAP may be switched off/);
  });
  it('names the server for sending as such', () => {
    const p = explain(err('auth', { server: 'outgoing' }), imap());
    expect(p).toMatchObject({ at: 'smtp_password', part: 'outgoing', text: 'smtp.okafor.example, the server for sending, did not accept your password.' });
    expect(p.reasons[0]).toMatch(/one of its own/);
    expect(explain(err('auth', { server: 'outgoing' }), imap(), true).text).toMatch(/did not accept this password/);
    expect(explain(err('auth', { server: 'outgoing' }), jmap).at).toBe('password');
  });
  it('does not block the account because of filters', () => {
    const p = explain(err('auth', { server: 'filters' }), imap());
    expect(p).toMatchObject({ at: null, part: 'filters', text: 'sieve.okafor.example, the server for filters, did not accept this password.' });
    expect(p.reasons[0]).toMatch(/without filters/);
  });
  it('does not guess where the engine knows', () => {
    const said = (message: string, config: AccountConfig, server: ApiError['server'] = 'incoming') => explain(err('auth', { message, server }), config);
    expect(said('Access with IMAP is switched off for this account. It can be switched on in the settings of the provider', imap())).toMatchObject({
      at: 'password', text: 'imap.okafor.example did not accept this password. Access with IMAP is switched off for this account. It can be switched on in the settings of the provider.', reasons: [], detail: null,
    });
    expect(said('The provider does not accept the normal password here, but an app password made for this purpose', imap()).reasons).toEqual([expect.stringMatching(/security settings/)]);
    expect(said('The server accepts no passwords, only signing in through the browser', imap(), 'outgoing')).toMatchObject({
      at: 'smtp_password', text: 'smtp.okafor.example, the server for sending, did not accept your password. The server accepts no passwords, only signing in through the browser.', reasons: [],
    });
    expect(said('The permission given in the browser does not include access to mail', graph)).toMatchObject({ at: null, text: 'Microsoft did not accept the sign-in. The permission given in the browser does not include access to mail.', reasons: [expect.stringMatching(/allow/)] });
  });
  it('speaks of what was asked for', () => {
    expect(explain(err('auth'), imap({ type: 'app_password' })).text).toMatch(/this app password/);
    expect(explain(err('auth'), jmap).text).toBe('api.okafor.example did not accept this API token.');
    expect(explain(err('auth'), graph)).toMatchObject({ at: null, text: 'Microsoft did not accept the sign-in.' });
  });
});

describe('a connection that fails', () => {
  it('points to the field that is probably wrong, and says what to do about it', () => {
    const net = (message: string, server: ApiError['server'] = 'incoming') => explain(err('network', { message, server }), imap());
    expect(net('The address of imap.okafor.example could not be found')).toMatchObject({ at: 'incoming.host', text: 'The address of imap.okafor.example could not be found.', reasons: [expect.stringMatching(/typing errors/)], detail: null });
    expect(net('smtp.okafor.example refused the connection on port 465', 'outgoing')).toMatchObject({ at: 'outgoing.port', reasons: ['Many servers use STARTTLS on port 587 instead.'] });
    expect(net('imap.okafor.example closed the connection while encryption was being set up')).toMatchObject({ at: 'incoming.tls', reasons: ['Many servers use STARTTLS on port 143 instead.'] });
    expect(net('There is no network connection to imap.okafor.example')).toMatchObject({ at: null, reasons: [expect.stringMatching(/^Connect this computer/)] });
    expect(explain(err('timeout', { server: 'outgoing' }), imap())).toMatchObject({ at: 'outgoing.port', reasons: ['Many servers use STARTTLS on port 587 instead.'] });
    expect(explain(err('protocol', { server: 'filters' }), imap())).toMatchObject({ at: 'filters.port', part: 'filters' });
  });
  it('does not say twice which side it is about', () => {
    expect(explain(err('network', { server: 'outgoing', message: 'Sending mail: The address of smtp.okafor.example could not be found' }), imap()).text).toBe('The address of smtp.okafor.example could not be found.');
    expect(explain(err('timeout', { server: 'incoming', message: 'Receiving mail: The server did not answer in time' }), imap())).toMatchObject({ text: 'imap.okafor.example does not answer on port 993.', detail: 'The server did not answer in time' });
    const both = explain(err('auth', { server: 'incoming', message: 'The server did not accept the user name or password. Sending mail does not work either: smtp.okafor.example refused the connection on port 465' }), imap());
    expect(both.detail).toContain('Sending mail does not work either');
  });
  it('blames nothing that was entered if the server has answered', () => {
    const busy = explain(err('network', { server: 'outgoing', message: 'The server cannot check the sign-in at the moment' }), imap());
    expect(busy).toMatchObject({ at: null, text: 'smtp.okafor.example, the server for sending, cannot be used right now. The server cannot check the sign-in at the moment.', detail: null });
    expect(explain(err('rate_limited', { message: 'The server allows no more connections at the moment' }), imap())).toMatchObject({ at: null, text: 'imap.okafor.example refuses further attempts for now. The server allows no more connections at the moment.', reasons: [expect.stringMatching(/^Wait/)] });
  });
  it('knows a server again whose name the engine spells differently', () => {
    const bücher: AccountConfig = { ...imap(), incoming: { protocol: 'imap', server: server('imap.bücher.example', 993) } };
    expect(explain(err('network', { message: 'imap.xn--bcher-kva.example refused the connection on port 993' }), bücher).at).toBe('incoming.port');
  });
  it('says what is wrong with the encryption, and what not to expect', () => {
    const tls = (message: string, config = imap()) => explain(err('tls_required', { server: 'incoming', message }), config);
    expect(tls('The server offers no encryption on this port')).toMatchObject({
      at: 'incoming.tls', text: 'There is no safe connection to imap.okafor.example on port 993. The server offers no encryption on this port. Your password was not sent.',
      reasons: ['Many servers use STARTTLS on port 143 instead.', expect.stringMatching(/the account cannot be used here/)], detail: null,
    });
    // The other port has the same old software behind it.
    expect(tls('imap.okafor.example only offers outdated encryption')).toMatchObject({ text: 'imap.okafor.example only offers outdated encryption. Your password was not sent.', reasons: [expect.stringMatching(/the account cannot be used here/)] });
  });
  it('points to the address where there is no host', () => {
    for (const kind of ['timeout', 'protocol', 'not_found'] as const) expect(explain(err(kind), jmap).at, kind).toBe('incoming.url');
    expect(explain(err('network', { message: 'Could not connect to api.okafor.example' }), jmap).at).toBe('incoming.url');
    expect(explain(err('timeout', { server: 'outgoing' }), jmap).at).toBe('incoming.url');
    expect(explain(err('network', { message: 'Microsoft has a temporary problem' }), graph)).toMatchObject({ at: null, text: 'Microsoft has a temporary problem.' });
  });
  it('blames IMAP only where IMAP was asked', () => {
    expect(explain(err('permission', { server: 'incoming' }), imap()).reasons).toEqual([expect.stringMatching(/IMAP may be switched off/)]);
    expect(explain(err('permission', { server: 'incoming', message: 'Access through POP3 is switched off for this account' }), imap()).reasons).toEqual([expect.stringMatching(/switch it on/)]);
    expect(explain(err('permission', { server: 'outgoing' }), imap()).reasons).toEqual([]);
  });
  it('points to what does not fit the server', () => {
    const plain = imap();
    if (plain.incoming.protocol === 'imap') plain.incoming.server.auth = 'cram_md5';
    expect(explain(err('unsupported', { server: 'incoming' }), plain)).toMatchObject({ at: 'incoming.auth', text: 'imap.okafor.example cannot be used like this. The engine says so.', reasons: [expect.stringMatching(/Automatic/)] });
    expect(explain(err('unsupported', { server: 'incoming' }), imap())).toMatchObject({ at: null, reasons: [] });
    expect(explain(err('unsupported'), jmap).at).toBe('incoming.url');
  });
  it('leaves everything else to the engine’s words', () => {
    expect(explain(err('invalid', { message: 'This account is already here.' }), imap())).toMatchObject({ at: null, text: 'This account is already here.', reasons: [], detail: null });
    expect(explain(err('storage', { message: '' }), imap()).text).toBe('That did not work.');
  });
});

describe('a program on this computer, like Proton Mail Bridge', () => {
  const bridge: AccountConfig = { ...imap(), incoming: { protocol: 'imap', server: server('127.0.0.1', 1143) }, outgoing: { protocol: 'smtp', server: server('127.0.0.1', 1025) }, sieve: null };
  it('has a password of its own', () => {
    const p = explain(err('auth', { server: 'incoming' }), bridge);
    expect(p).toMatchObject({ at: 'password', text: 'The program on this computer did not accept this password.' });
    expect(p.reasons).toEqual([expect.stringMatching(/password of its own/)]);
  });
  it('may not be running, or expect something else', () => {
    expect(explain(err('network', { server: 'incoming', message: '127.0.0.1 refused the connection on port 1143' }), bridge)).toMatchObject({
      at: 'incoming.port', text: 'No program on this computer answers on port 1143.', reasons: [expect.stringMatching(/^Start the program/)], detail: '127.0.0.1 refused the connection on port 1143',
    });
    // It listens, but says nothing because it waits for the encryption to begin.
    expect(explain(err('timeout', { server: 'incoming' }), bridge)).toMatchObject({ at: 'incoming.tls', reasons: [expect.stringMatching(/another kind of encryption/)] });
  });
});

it('ends a sentence that the engine left open', () => {
  expect(sentence(' The server took too long ')).toBe('The server took too long.');
  for (const t of ['', 'Done.', 'Really?', 'Wait…']) expect(sentence(t)).toBe(t);
});

it('names a secret as a field and within a sentence', () => {
  expect(secretLabel({ type: 'app_password' })).toBe('App password');
  expect(secretLabel({ type: 'api_token' })).toBe('API token');
});
it('takes a token along that was entered as a password, but never replaces what is there', () => {
  const s = { password: 'tok', token: '', sending: '' };
  carry(s, { type: 'password' }, { type: 'api_token' });
  expect(s.token).toBe('tok');
  s.password = 'other';
  carry(s, { type: 'password' }, { type: 'app_password' });
  carry(s, { type: 'api_token' }, { type: 'password' });
  expect(s).toEqual({ password: 'other', token: 'tok', sending: '' });
});

it('explains what happened in the browser', () => {
  expect(explainOAuth(err('cancelled'), { type: 'google' }).text).toMatch(/cancelled/);
  expect(explainOAuth(err('auth', { detail: 'access_denied' }), { type: 'google' })).toMatchObject({ text: 'Google did not give Postrider access to your mail.', detail: 'The server did not accept the user name or password\naccess_denied' });
  expect(explainOAuth(err('invalid', { message: 'You signed in as a@x.example, not as b@x.example.' }), { type: 'google' })).toMatchObject({ text: 'You signed in as a@x.example, not as b@x.example.', detail: null });
  // The name is not said twice, also where the engine knows only the first part of it.
  const own = { type: 'custom', issuer: 'https://login.okafor.example/realm' } as const;
  expect(explainOAuth(err('network', { message: 'login.okafor.example could not be reached' }), own).text).toBe('login.okafor.example could not be reached.');
  expect(explainOAuth(err('network', { message: 'There is no connection' }), own).text).toBe('Cannot reach login.okafor.example/realm. There is no connection.');
});

it('leaves it to the engine to say why the browser was not even opened', () => {
  const message = 'Access would be handed to mail.tidewater.example, which does not belong to the service where you sign in';
  expect(explainOAuth(err('permission', { message }), { type: 'google' }, false)).toMatchObject({ text: `${message}.`, reasons: [expect.stringMatching(/^Check the names of the servers/)], detail: null });
  expect(explainOAuth(err('permission', { message: 'The provider did not give access' }), { type: 'google' }).text).toBe('Google did not give Postrider access to your mail.');
});
it('knows when only a registration is missing', () => {
  const message = 'This provider wants a client ID, and there is none in the settings';
  expect([wantsClient(err('invalid', { message })), wantsClient(err('unsupported', { message }))]).toEqual([true, true]);
  expect(wantsClient(err('unsupported', { message: 'Yahoo does not let programs like this one sign in through the browser' }))).toBe(false);
  // Then there is one, and it is wrong.
  expect(wantsClient(err('auth', { message: 'The provider does not accept the client ID that this program uses' }))).toBe(false);
});

it('removes the spaces of a grouped secret, but never touches a password', () => {
  expect(cleanSecret({ type: 'app_password' }, ' abcd efgh\u00a0ijkl mnop ')).toBe('abcdefghijklmnop');
  expect(cleanSecret({ type: 'api_token' }, 'fmu1 x\t')).toBe('fmu1x');
  expect(cleanSecret({ type: 'password' }, ' two words ')).toBe(' two words ');
  expect(cleanSending({ type: 'api_token' }, 'two words')).toBe('two words');
  expect(cleanSending({ type: 'app_password' }, 'abcd efgh')).toBe('abcdefgh');
});
