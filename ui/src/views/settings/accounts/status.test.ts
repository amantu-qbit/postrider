import type { Account, ApiError, ErrorKind, SignIn, SyncStatus } from '$lib/ipc/client';
import { describe, expect, it } from 'vitest';
import { fixName, stateOf } from './status';

const NOW = Date.UTC(2026, 11, 23, 9);
const account = (sign_in: SignIn = { type: 'password' }, protocol: 'imap' | 'graph' = 'imap', enabled = true) => ({
  id: 1, enabled, caps: { push: false }, config: { incoming: protocol === 'graph' ? { protocol } : { protocol, server: { host: 'imap.a.example' } }, sign_in },
}) as Account;
const status = (state: SyncStatus['state'], more: Partial<SyncStatus> = {}): SyncStatus => ({ account_id: 1, state, done: null, total: null, error: null, last_sync: NOW / 1000 - 120, ...more });
const broken = (kind: ErrorKind, more: Partial<ApiError> = {}, a = account()) => stateOf(a, status('error', { error: { kind, message: 'Words', ...more } }), NOW);

describe('stateOf', () => {
  it('says when all is well', () => {
    expect(stateOf(account(), status('idle'), NOW)).toMatchObject({ text: 'Up to date', when: 'checked 2 minutes ago' });
    expect(stateOf({ ...account(), caps: { push: true } } as Account, status('idle'), NOW)).toEqual({ icon: 'check', text: 'Up to date' });
    expect(stateOf(account(), status('idle', { last_sync: null }), NOW).when).toBeUndefined();
    expect(stateOf(account(), status('idle', { last_sync: NOW / 1000 - 90 * 86_400 }), NOW).when).toBeUndefined();
  });
  it('shows how far the download is', () => {
    const s = stateOf(account(), status('backfilling', { done: 4600, total: 18_400 }), NOW);
    expect(s.text).toBe('Downloading older mail, 4,600 of 18,400');
    expect(s.progress).toBeCloseTo(0.25);
    expect(stateOf(account(), status('backfilling'), NOW).progress).toBeUndefined();
    expect(stateOf(account(), status('backfilling', { done: 5, total: 4 }), NOW).progress).toBe(1);
  });
  it('is not worried about an account that is off', () => {
    expect(stateOf(account(undefined, 'imap', false), status('error', { error: { kind: 'auth', message: '' } }), NOW).problem).toBeUndefined();
  });
  it('names the program on this computer that is not running', () => {
    const local = (port: number, tls: string, more: object = {}) => ({ ...account(), email: 'robin@okafor.example', certificate_exceptions: [], config: { incoming: { protocol: 'imap', server: { host: '127.0.0.1', port, tls } }, sign_in: { type: 'password' } }, ...more }) as unknown as Account;
    const off = status('offline', { error: { kind: 'network', message: '127.0.0.1 refused the connection on port 1143' } });
    const proton = 'Proton Mail Bridge is not running. New mail comes as soon as you start it.';
    expect(stateOf(local(1143, 'start_tls'), off, NOW).text).toBe(proton);
    expect(stateOf(local(2143, 'implicit', { certificate_exceptions: [{ host: '127.0.0.1', subject: 'CN=127.0.0.1,O=Proton AG' }] }), off, NOW).text).toBe(proton);
    expect(stateOf(local(2143, 'implicit', { email: 'robin@pm.me' }), off, NOW).text).toBe(proton);
    // DavMail, for example.
    expect(stateOf(local(1143, 'none'), off, NOW).text).toBe('The program on this computer that your mail goes through is not running. New mail comes as soon as you start it.');
    expect(stateOf(account(), off, NOW).text).toBe('Offline. Continues when there is a connection.');
  });
  it('offers what helps first', () => {
    expect(broken('auth').problem!.fixes).toEqual(['password', 'servers']);
    expect(broken('auth', {}, account({ type: 'oauth', provider: { type: 'microsoft' } }, 'graph')).problem!.fixes).toEqual(['browser']);
    expect(broken('network').problem!.fixes).toEqual(['retry', 'servers']);
    // Through a proxy, that is the next to be suspected.
    const through = (kind: ErrorKind) => stateOf(account(), status('error', { error: { kind, message: 'Words' } }), NOW, true).problem!.fixes;
    expect([through('network'), through('timeout'), through('auth')]).toEqual([['retry', 'proxy', 'servers'], ['retry', 'proxy', 'servers'], ['password', 'servers']]);
    expect(broken('tls_required').problem!.fixes[0]).toBe('servers');
    expect(broken('rate_limited').problem!.fixes).toEqual(['retry']);
  });
  it('can only show a certificate that there is', () => {
    expect(broken('certificate').problem!.fixes).toEqual(['servers', 'retry']);
    expect(broken('certificate', { certificate: { can_trust: true } as ApiError['certificate'] }).problem!.fixes[0]).toBe('certificate');
  });
  it('tells what needs the user from what passes', () => {
    for (const kind of ['auth', 'certificate', 'tls_required'] as const) expect(broken(kind).tone, kind).toBe('danger');
    for (const kind of ['network', 'timeout', 'rate_limited', 'internal'] as const) expect(broken(kind).tone, kind).toBe('warn');
  });
  it('does not take another attempt for a repair', () => {
    const again = (kind: ErrorKind) => stateOf(account(), status('connecting', { error: { kind, message: 'Words' } }), NOW);
    expect(again('auth').problem!.fixes[0]).toBe('password');
    expect(again('network').text).toMatch(/^Offline/);
    expect(stateOf(account(), status('connecting'), NOW).text).toBe('Connecting…');
  });
  it('knows that mail can come in and still not go out', () => {
    const sending: ApiError = { kind: 'auth', message: 'Words', server: 'outgoing' };
    const state = (s: SyncStatus) => stateOf(account(), s, NOW, false, sending);
    expect(state(status('idle'))).toMatchObject({ text: 'Mail cannot be sent', tone: 'danger', problem: { error: sending, fixes: ['password', 'servers'] } });
    expect(state(status('offline')).text).toMatch(/^Offline/);
    expect(state(status('error', { error: { kind: 'certificate', message: 'Words' } })).text).toBe('No secure connection');
  });
  it('survives an error without a reason', () => expect(stateOf(account(), status('error'), NOW).problem!.error.message).not.toBe(''));
});

it('names the buttons after what has to be typed', () => {
  expect(fixName('password', account())).toBe('Enter password');
  expect(fixName('password', account({ type: 'app_password' }))).toBe('Enter app password');
  expect(fixName('password', account({ type: 'api_token' }))).toBe('Enter API token');
  expect(fixName('browser', account())).toBe('Sign in again');
});
