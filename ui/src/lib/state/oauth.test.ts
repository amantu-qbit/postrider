import { beforeEach, describe, expect, it } from 'vitest';
import { RpcError, type AccountConfig, type AppEvent, type OAuthClient, type OAuthProviderInfo } from '$lib/ipc/client';
import { BrowserSignIn, type Engine } from './oauth.svelte';

const config: AccountConfig = { incoming: { protocol: 'graph' }, outgoing: { protocol: 'same_as_incoming' }, sieve: null, sign_in: { type: 'oauth', provider: { type: 'microsoft' } } };
const me = 'robin@okafor.example';

let emit: (e: AppEvent) => void;
let listeners: Set<(e: AppEvent) => void>;
let cancelledFlows: string[];
let reply: (flow: string) => void;
let b: BrowserSignIn;
let clients: OAuthClient[];
let providers: OAuthProviderInfo[] | null;
const settle = () => new Promise((r) => setTimeout(r));

beforeEach(() => {
  listeners = new Set();
  cancelledFlows = [];
  clients = [];
  providers = [];
  emit = (e) => { for (const l of [...listeners]) l(e); };
  const engine: Engine = {
    call: ((method: string, params: { flow: string }) => {
      if (method === 'accounts.oauth_cancel') { cancelledFlows.push(params.flow); return Promise.resolve({}); }
      if (method === 'accounts.oauth_providers') return providers ? Promise.resolve(providers) : Promise.reject(new RpcError({ kind: 'internal', message: '' }));
      return new Promise<unknown>((resolve) => { reply = (flow) => resolve({ flow, auth_url: `https://login.example/${flow}` }); });
    }) as Engine['call'],
    on: (l) => { listeners.add(l); return () => listeners.delete(l); },
    clients: () => clients,
    saveClients: async (c) => void (clients = c),
  };
  b = new BrowserSignIn(engine);
});

describe('BrowserSignIn', () => {
  it('waits for its own answer and leaves nothing behind', async () => {
    const done = b.start(me, config);
    reply('a');
    await settle();
    expect(b.url).toBe('https://login.example/a');
    emit({ type: 'oauth', flow: 'other', error: null });
    emit({ type: 'oauth', flow: 'a', error: null });
    expect(await done).toBe('a');
    expect(b.url).toBeNull();
    expect(listeners.size).toBe(0);
    expect(cancelledFlows).toEqual([]);
  });

  it('knows an answer that was faster than the reply', async () => {
    const done = b.start(me, config);
    emit({ type: 'oauth', flow: 'a', error: null });
    reply('a');
    expect(await done).toBe('a');
  });

  it('hands on what the provider or the engine objects to', async () => {
    const done = b.start(me, config);
    reply('a');
    await settle();
    emit({ type: 'oauth', flow: 'a', error: { kind: 'auth', message: 'Access was denied.', detail: 'access_denied' } });
    await expect(done).rejects.toMatchObject({ kind: 'auth', message: 'Access was denied.', detail: 'access_denied' });
    expect(b.url).toBeNull();
  });

  it('can be cancelled while waiting, and before the page is open', async () => {
    const waiting = b.start(me, config);
    reply('a');
    await settle();
    b.cancel();
    await expect(waiting).rejects.toMatchObject({ kind: 'cancelled' });
    expect(cancelledFlows).toEqual(['a']);

    const early = b.start(me, config);
    b.cancel();
    reply('b');
    await expect(early).rejects.toMatchObject({ kind: 'cancelled' });
    expect(cancelledFlows).toEqual(['a', 'b']);
    expect(b.url).toBeNull();
    expect(listeners.size).toBe(0);
  });

  it('gives up the first attempt when a second one starts', async () => {
    const first = b.start(me, config);
    reply('a');
    await settle();
    const second = b.start(me, config);
    await expect(first).rejects.toMatchObject({ kind: 'cancelled' });
    reply('b');
    await settle();
    expect(b.url).toBe('https://login.example/b');
    emit({ type: 'oauth', flow: 'b', error: null });
    expect(await second).toBe('b');
  });
});

describe('a permission that was not used', () => {
  const failed = (kind: RpcError['kind'], flow = 'a') => b.failed(flow, me, config, new RpcError({ kind, message: '' }));

  it('is good for one more attempt of the same person at the same provider', () => {
    failed('timeout');
    expect(b.take('dana@okafor.example', config)).toBeNull();
    expect(b.take(me, { ...config, sign_in: { type: 'oauth', provider: { type: 'google' } } })).toBeNull();
    expect(b.take(me, config)).toBe('a');
    expect(b.take(me, config)).toBeNull();
    expect(cancelledFlows).toEqual([]);
  });
  it('is given back if it was refused, or if nobody needs it any more', () => {
    failed('auth');
    expect(cancelledFlows).toEqual(['a']);
    expect(b.take(me, config)).toBeNull();
    failed('network', 'b');
    b.giveBack();
    b.giveBack();
    expect(cancelledFlows).toEqual(['a', 'b']);
  });
});

it('knows who has to register first', async () => {
  const google = { type: 'google' } as const, own = { type: 'custom', issuer: 'https://login.example' } as const;
  const info = (available: boolean): OAuthProviderInfo => ({ provider: google, name: 'Google', available, redirect_uri: null, guide_url: null });
  providers = [info(false)];
  expect(await b.isStranger(google)).toBe(true);
  // Nobody knows it, so the attempt has to show it.
  expect(await b.isStranger(own)).toBe(false);
  await b.saveClient({ provider: google, client_id: 'mine', client_secret: null });
  await b.saveClient({ provider: google, client_id: 'better', client_secret: null });
  expect(clients.map((c) => c.client_id)).toEqual(['better']);
  expect(b.client(google)?.client_id).toBe('better');
  expect(await b.isStranger(google)).toBe(false);
  clients = [];
  providers = [info(true)];
  expect(await b.isStranger(google)).toBe(false);
  providers = null;
  expect(await b.isStranger(google)).toBe(false);
});
