import { connect, rpc, type Address, type Message } from '$lib/ipc/client';
import { beforeAll, expect, it } from 'vitest';
import { app } from './app.svelte';
import { addPerson, isBlocked, isMe, manyToAnswer, personAt } from './people';

beforeAll(async () => { await connect(() => {}); });

it('keeps what was decided about a sender when they become a contact', async () => {
  await rpc('senders.block', { sender: 'nadia@castellan.example', blocked: true });
  await rpc('senders.trust', { sender: 'office@castellan.example', allow_images: true });

  expect(await addPerson({ name: 'Nadia Castellan', email: 'Nadia@Castellan.example' })).toBe(true);
  expect(await personAt('nadia@castellan.example')).toMatchObject({ name: 'Nadia Castellan', saved: true, blocked: true, allow_images: false });
  await addPerson({ name: null, email: 'office@castellan.example' });
  expect(await personAt('office@castellan.example')).toMatchObject({ name: '', saved: true, blocked: false, allow_images: true });
  expect(await rpc('senders.list')).toEqual(expect.arrayContaining([
    { sender: 'nadia@castellan.example', blocked: true, allow_images: false }, { sender: 'office@castellan.example', blocked: false, allow_images: true },
  ]));
});

it('knows who is blocked, also by their domain', () => {
  const entry = (sender: string, blocked: boolean, allow_images = false) => ({ sender, blocked, allow_images });
  const decided = [entry('ads@shop.example', true), entry('@noise.example', true), entry('friend@noise.example', false), entry('news@noise.example', false, true)];
  expect(isBlocked(decided, 'Ads@Shop.example')).toBe(true);
  expect(isBlocked(decided, 'help@shop.example')).toBe(false);
  expect(isBlocked(decided, 'anybody@noise.example')).toBe(true);
  expect(isBlocked(decided, 'friend@noise.example')).toBe(false);
  // Their pictures may be shown, and nobody has said that their mail is wanted.
  expect(isBlocked(decided, 'news@noise.example')).toBe(true);
});

it('leaves a contact of the user alone', async () => {
  const before = (await rpc('contacts.list', { text: '', kind: 'saved', offset: 0, limit: 1 })).items[0]!;
  expect(await addPerson({ name: 'Somebody Else', email: before.email.toUpperCase() })).toBe(false);
  expect(await personAt(before.email)).toEqual(before);
});

it('finds an address among many that share its words', async () => {
  for (let i = 0; i < 3; i++) await addPerson({ name: `Anna ${i}`, email: `a@b${i}.example` });
  expect((await personAt('a@b2.example')).name).toBe('Anna 2');
  // `a`, `b` and `example` begin words of all three.
  expect((await personAt('a@b.example')).id).toBe(0);
});

it('offers an answer to everybody only if there is somebody besides the sender', async () => {
  app.accounts = (await rpc('app.bootstrap')).accounts;
  const own = app.accounts[0]!.identities[0]!.email;
  expect(isMe(own.toUpperCase())).toBe(true);
  const at = (...names: string[]): Address[] => names.map((n) => ({ name: null, email: n.includes('@') ? n : `${n}@x.example` }));
  const m = (change: Partial<Message>) => manyToAnswer({ from: at('kofi')[0]!, also_from: [], to: at(own), cc: [], outgoing: false, ...change } as Message);
  expect(m({})).toBe(false);
  expect(m({ cc: at(own.toUpperCase(), 'KOFI') })).toBe(false);
  expect(m({ cc: at('ines') })).toBe(true);
  // An answer goes to all of its authors anyway.
  expect(m({ also_from: at('hanna'), cc: at('hanna') })).toBe(false);
  // Written by the user: an answer goes to those who got it.
  expect(m({ outgoing: true, to: at('kofi') })).toBe(false);
  expect(m({ outgoing: true, to: at('kofi', 'ines') })).toBe(true);
});
