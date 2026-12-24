import type { AccountConfig, ServerConfig } from '$lib/ipc/client';
import { expect, it } from 'vitest';
import { inWords, serverInWords, signInWords } from './servers';

const server = (host: string, port = 993, more: Partial<ServerConfig> = {}): ServerConfig => ({ host, port, tls: 'implicit', username: 'robin@okafor.example', auth: 'auto', ...more });
const imap: AccountConfig = { incoming: { protocol: 'imap', server: server('imap.okafor.example') }, outgoing: { protocol: 'smtp', server: server('smtp.okafor.example', 465) }, sieve: null, sign_in: { type: 'password' } };
const same = { protocol: 'same_as_incoming' } as const;

it('names the protocol and the hosts', () => {
  expect(inWords(imap)).toBe('IMAP at imap.okafor.example, sending through smtp.okafor.example');
  expect(inWords({ ...imap, outgoing: { protocol: 'smtp', server: server('imap.okafor.example', 465) } })).toBe('IMAP and SMTP at imap.okafor.example');
  expect(inWords({ ...imap, incoming: { protocol: 'jmap', session_url: 'https://api.fastmail.com/jmap/session', username: 'r' }, outgoing: same })).toBe('JMAP at api.fastmail.com');
  expect(inWords({ ...imap, incoming: { protocol: 'ews', url: 'https://mail.example.com/EWS/Exchange.asmx', username: 'r' } })).toBe('Exchange at mail.example.com, sending through smtp.okafor.example');
  expect(inWords({ ...imap, incoming: { protocol: 'graph' }, outgoing: same })).toBe('Microsoft Graph');
});
it('says how the connection is protected', () => {
  expect(serverInWords(server('a.example'))).toBe('a.example, port 993, encrypted with TLS');
  expect(serverInWords(server('127.0.0.1', 1143, { tls: 'none' }))).toBe('127.0.0.1, port 1143, not encrypted');
});
it('says how one signs in', () => {
  expect(signInWords({ type: 'password' })).toBe('With a password');
  expect(signInWords({ type: 'app_password' })).toBe('With an app password');
  expect(signInWords({ type: 'oauth', provider: { type: 'google' } })).toBe('With Google, in the browser');
  expect(signInWords({ type: 'oauth', provider: { type: 'custom', issuer: 'https://login.example.org/realm' } })).toBe('With login.example.org/realm, in the browser');
});
