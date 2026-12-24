import type { Account, AccountDiagnostics, Diagnostics, ProviderCaps, SyncStatus } from '$lib/ipc/client';
import { expect, test } from 'vitest';
import { abilities, connection, duration, namesOnly, report, tlsOnly, type Known } from './diagnostics';

const NOW = Date.UTC(2026, 11, 23, 12);
const caps: ProviderCaps = {
  multi_mailbox: false, keywords: true, push: true, server_search: true, server_threads: false, quota: true, submission: false, auto_saves_sent: false, vacation: false, create_mailboxes: true, drop_box: false,
  features: ['IDLE', 'UTF8=ACCEPT', 'urn:ietf:params:jmap:mail', 'https://www.tidewater.example/dev', 'robin@tidewater.example', 'imap.tidewater.example'],
};
const d: AccountDiagnostics = {
  account_id: 7, protocol: 'imap', connected: true, push: true, tls: 'TLS 1.3 with imap.tidewater.example, TLS13_AES_256_GCM_SHA384, X25519MLKEM768', caps, last_sync: NOW / 1000 - 120,
  last_error: { kind: 'protocol', message: 'NO [ALERT] robin@tidewater.example must sign in at www.tidewater.example' },
};
const server = { host: 'imap.tidewater.example', port: 993, tls: 'implicit', username: 'robin@tidewater.example', auth: 'auto' } as const;
const account: Account = {
  id: 7, email: 'robin@tidewater.example', name: 'Tidewater', color: '#b8860b', enabled: true, position: 0, own_smtp_password: false, caps, identities: [], certificate_exceptions: [], only_here: 0,
  config: { incoming: { protocol: 'imap', server }, outgoing: { protocol: 'smtp', server: { ...server, host: 'smtp.tidewater.example', port: 587, tls: 'start_tls' } }, sieve: null, sign_in: { type: 'password' } },
} as Account;
const status: SyncStatus = { account_id: 7, state: 'error', last_sync: null, error: { kind: 'auth', message: 'Robin, sign in again.', detail: 'robin@tidewater.example', server: 'incoming' } } as SyncStatus;
const all: Diagnostics = { version: '0.1.0', uptime_secs: 7200, memory_bytes: 48_600_000, database_bytes: 312_000_000, files_bytes: 86_400_000, messages: 1234, threads: 987, queued_operations: 1, problems: [], accounts: [d] };
const text = (known: Known) => report(all, [known], 'linux', 'Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15', NOW);

test('the text for others names nobody and no server, whatever the engine wrote', () => {
  const out = text({ d, account, status });
  expect(out).not.toMatch(/robin|tidewater|example|@|NO \[ALERT]/i);
  expect(out).not.toContain('#b8860b');
});
test('and still says what helps', () => {
  expect(text({ d, account, status })).toBe(`Postrider 0.1.0 on Linux, running for 2 hours
Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15
Memory 49 MB without the window, database 312 MB, files 86 MB
1,234 messages in 987 conversations, 1 change waiting

Account 1: IMAP, connected, push, TLS 1.3, TLS13_AES_256_GCM_SHA384, X25519MLKEM768
  Setup: imap 993 implicit, smtp 587 start_tls, password
  Server: keywords, push, server_search, quota, create_mailboxes
  Features: IDLE, UTF8=ACCEPT, urn:ietf:params:jmap:mail
  Last complete check: 2 minutes ago
  Problem: auth, incoming server`);
});
test('what a check has found is for those who repair it', () => {
  const found = report({ ...all, problems: ['3 wrong counts (corrected)', 'a page cannot be read'] }, [], 'linux', 'agent', NOW);
  expect(found).toContain('1 change waiting\nFound by the check after an unexpected end:\n  3 wrong counts (corrected)\n  a page cannot be read');
});
test('an account that has gone meanwhile, or is switched off', () => {
  expect(text({ d, account: undefined, status: undefined })).toContain('Account 1: unknown, connected');
  expect(text({ d, account: undefined, status: undefined })).toContain('Problem: protocol');
  expect(text({ d, account: { ...account, enabled: false }, status: undefined })).toContain('Account 1: IMAP, switched off');
});

test('only known names are taken from what describes the encryption', () => {
  expect(tlsOnly('TLSv1_3')).toBe('TLSv1_3');
  expect(tlsOnly('tls-mail.example.com')).toBe('encrypted');
  expect(tlsOnly('TLS 1.2 (TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384, secp256r1)')).toBe('TLS 1.2, TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384, secp256r1');
});
test('features with an address in them are left out', () => {
  expect(namesOnly(['IDLE', 'a@b', 'mail.example.com', 'http://x', 'x y', ''])).toEqual(['IDLE']);
});

test('in words', () => {
  expect(abilities(caps)).toBe('Labels, new folders, search on the server, space used');
  expect(connection({ d: { ...d, tls: 'TLS 1.3' }, account })).toBe('IMAP. Connected, encrypted with TLS 1.3');
  // No connection is open: that says nothing about encryption.
  expect(connection({ d: { ...d, tls: null }, account })).toBe('IMAP. Can be reached, no connection is open at the moment');
  expect(report({ version: '1', uptime_secs: 1, memory_bytes: 1, database_bytes: 1, files_bytes: 1, messages: 1, threads: 1, queued_operations: 0, problems: [], accounts: [] }, [{ d: { ...d, tls: null }, account, status: undefined }], 'linux', '')).toContain('connected, push, none open');
  const local = { ...account, config: { ...account.config, incoming: { protocol: 'imap', server: { ...server, tls: 'none' } } } } satisfies Account;
  expect(connection({ d: { ...d, tls: null }, account: local })).toBe('IMAP. Connected, not encrypted');
  expect(connection({ d: { ...d, connected: false }, account })).toBe('IMAP. Not connected');
  expect(connection({ d, account: { ...account, enabled: false } })).toBe('IMAP. Switched off');
  expect([5, 120, 5400, 172_800].map(duration)).toEqual(['5 seconds', '2 minutes', '2 hours', '2 days']);
});
