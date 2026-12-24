import type { SyncStatus } from '$lib/ipc/client';
import { expect, test } from 'vitest';
import { asks, damaged, lineOf, reachable } from './syncline';

const NOW = Date.UTC(2026, 9, 5, 12);

const status = (state: SyncStatus['state'], kind?: string): SyncStatus => ({
  account_id: 1, state, done: null, total: null, last_sync: 1_000, error: kind ? { kind, message: 'It does not work' } as SyncStatus['error'] : null,
});
const text = (...all: SyncStatus[]) => lineOf(all.map((s, i) => ({ name: ['Home', 'Work', 'Club'][i]!, status: s }))).text;

test('says which account is offline if the others are not', () => {
  const [on, off] = [status('idle'), status('offline', 'network')];
  expect(text(off)).toBe('Offline. Changes are sent later.');
  expect(text(off, off)).toBe('Offline. Changes are sent later.');
  expect(text(on, off)).toBe('Work is offline. Changes are sent later.');
  expect(text(off, on, off)).toBe('2 of 3 accounts are offline. Changes are sent later.');
  expect(text(status('offline', 'rate_limited'))).toBe('The server of Home is busy. Changes are sent later.');
});

test('names the program on this computer that is not running', () => {
  const program = 'Proton Mail Bridge';
  const [on, off] = [status('idle'), status('offline', 'network')];
  const line = (...all: [string, SyncStatus, string | null][]) => lineOf(all.map(([name, s, p]) => ({ name, status: s, program: p }))).text;
  expect(line(['Proton', off, program])).toBe('Proton Mail Bridge is not running. Changes are sent later.');
  expect(line(['Home', on, null], ['Proton', off, program])).toBe('Proton Mail Bridge is not running. Changes are sent later.');
  expect(line(['Proton', status('connecting', 'network'), program])).toBe('Proton Mail Bridge is not running. Changes are sent later.');
  // The network is gone, and that is what matters.
  expect(line(['Home', off, null], ['Proton', off, program])).toBe('Offline. Changes are sent later.');
  expect(line(['Proton', status('offline', 'timeout'), program])).toBe('Offline. Changes are sent later.');
});

test('trying again does not make it flicker', () => {
  expect(text(status('connecting', 'timeout'))).toBe(text(status('offline', 'timeout')));
  expect(text(status('connecting', 'auth'))).toBe('Sign in to Home again');
  expect(text(status('connecting'))).toBe('Syncing…');
});

test('what needs the user comes before what passes by itself', () => {
  expect(lineOf([{ name: 'Home', status: status('offline', 'network') }, { name: 'Work', status: status('error', 'certificate') }]))
    .toMatchObject({ text: 'Work: the connection is not secure', tone: 'error', action: { to: 'accounts', account: 1 } });
  expect(text(status('error', 'protocol'))).toBe('Home: It does not work');
});

test('a full disk is not the fault of an account', () => {
  const full: SyncStatus = { ...status('error'), error: { kind: 'storage', message: 'The disk is full' } as SyncStatus['error'] };
  expect(lineOf([{ name: 'Home', status: status('idle') }, { name: 'Work', status: full }]))
    .toMatchObject({ text: 'The disk is full. Nothing new can be stored.', tone: 'error', action: { label: 'Retry' } });
});

test('trying again does not help against damage', () => {
  const spoilt = { ...status('error'), error: { kind: 'storage', message: 'The local database is damaged' } as SyncStatus['error'] };
  expect(lineOf([{ name: 'Home', status: spoilt }])).toBe(damaged);
});

test('a server can be reached if nothing says the opposite', () => {
  expect([status('idle'), status('syncing'), status('connecting')].map(reachable)).toEqual([true, true, true]);
  expect([status('offline'), status('offline', 'timeout'), status('connecting', 'network'), status('error', 'auth'), undefined].map(reachable))
    .toEqual([false, false, false, false, false]);
});

test('a server is being asked while its account connects and syncs, not while older mail arrives', () => {
  expect((['idle', 'connecting', 'syncing', 'backfilling', 'offline', 'error'] as const).filter((s) => asks(status(s)))).toEqual(['connecting', 'syncing']);
  expect(asks(status('connecting', 'timeout'))).toBe(true);
  expect(asks(undefined)).toBe(false);
});

test('is quiet when all is well', () => {
  const checked = (ago: number) => lineOf([{ name: 'Home', status: { ...status('idle'), last_sync: NOW / 1000 - ago } }], false, NOW);
  expect(checked(120)).toMatchObject({ text: 'Up to date, 2 minutes ago', action: { label: 'Sync now' } });
  expect(checked(30 * 86400)).toMatchObject({ text: 'Up to date, long ago' });
  // The clock has been set back since.
  expect(checked(-3600)).toMatchObject({ text: 'Up to date, now' });
  expect(lineOf([])).toMatchObject({ text: 'Up to date' });
  // A server that announces what is new has not been asked for hours, and nothing is missing.
  expect(lineOf([{ name: 'Home', status: { ...status('idle'), last_sync: NOW / 1000 - 7200 }, announces: true }], false, NOW)).toMatchObject({ text: 'Up to date' });
  expect(lineOf([{ name: 'Home', status: { ...status('backfilling'), done: 500, total: 2000 } }])).toMatchObject({ text: 'Older mail: 500 of 2,000', progress: 0.25 });
  // One line for all: while two accounts are filled, it tells how much there is of both.
  const [home, work] = [{ ...status('backfilling'), done: 500, total: 2000 }, { ...status('backfilling'), done: 700, total: 3000 }];
  expect(lineOf([{ name: 'Home', status: home }, { name: 'Work', status: work }, { name: 'Club', status: status('idle') }])).toMatchObject({ text: 'Older mail: 1,200 of 5,000', progress: 0.24 });
});
