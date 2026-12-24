import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { AppEvent, OutboxItem, Settings } from '$lib/ipc/client';
import { app } from './app.svelte';

/** An engine that is busy: it answers a change of the settings only when it is told to. */
const engine = vi.hoisted(() => ({
  stored: {} as object, waiting: [] as ((error?: Error) => void)[],
  /** Everything else it answers at once, or, if this is a list, when it is told to and with what. */
  asked: null as { method: string; answer: (a: object) => void }[] | null,
  tell: null as unknown as (e: AppEvent) => void,
}));
const everything = vi.hoisted(() => () => ({ settings: engine.stored, accounts: [], mailboxes: [], templates: [], tabs: [], outbox: [], sync: [], store: 'open' }));
vi.mock('$lib/ipc/client', async (original) => ({
  ...(await original<object>()),
  connect: async (tell: typeof engine.tell) => { engine.tell = tell; },
  shell: () => ({}),
  rpc: (method: string, params: object) => method === 'settings.set'
    ? new Promise((resolve, reject) => engine.waiting.push((error) => { if (error) reject(error); else resolve((engine.stored = params)); }))
    : engine.asked ? new Promise((answer) => engine.asked!.push({ method, answer })) : Promise.resolve(everything()),
}));
const settle = () => new Promise((r) => setTimeout(r));
async function answer(error?: Error): Promise<void> {
  await settle();
  engine.waiting.shift()!(error);
  await settle();
}

describe('saving settings', () => {
  beforeEach(async () => {
    engine.stored = { conversations: false, category_tabs: false, undo_send_secs: 5 } satisfies Partial<Settings>;
    engine.waiting = [];
    await app.reload();
  });

  it('takes effect at once', async () => {
    const saved = app.save({ conversations: true });
    expect(app.settings.conversations).toBe(true);
    await answer();
    await saved;
    expect(engine.stored).toEqual({ conversations: true, category_tabs: false, undo_send_secs: 5 });
  });

  it('loses nothing that is changed while the engine is busy', async () => {
    void app.save({ conversations: true });
    void app.save({ category_tabs: true });
    await answer();
    // The answer to the first change knows nothing of the second.
    expect(app.settings).toMatchObject({ conversations: true, category_tabs: true });
    void app.save({ undo_send_secs: 30 });
    await answer();
    await answer();
    expect(engine.stored).toEqual({ conversations: true, category_tabs: true, undo_send_secs: 30 });
    expect(app.settings).toEqual(engine.stored);
  });

  it('keeps what is on its way when everything is loaded again', async () => {
    void app.save({ category_tabs: true });
    await app.reload();
    expect(app.settings.category_tabs).toBe(true);
    await answer();
    expect(app.settings).toEqual({ conversations: false, category_tabs: true, undo_send_secs: 5 });
  });

  it('takes back only what could not be saved', async () => {
    const first = app.save({ conversations: true }).catch((e: Error) => e.message);
    void app.save({ category_tabs: true });
    await answer(new Error('The disk is full.'));
    expect(await first).toBe('The disk is full.');
    expect(app.settings).toMatchObject({ conversations: false, category_tabs: true });
    await answer();
    expect(engine.stored).toEqual({ conversations: false, category_tabs: true, undo_send_secs: 5 });
    expect(app.settings).toEqual(engine.stored);
  });
});

describe('an engine that tells what changes before it answers', () => {
  const account = { id: 1, enabled: true };
  const inbox = { id: 5, account_id: 1, role: 'inbox', name: 'Inbox', total: 7, unread: 2 };
  const quiet = { account_id: 1, state: 'idle', done: null, total: null, error: null, last_sync: 1 } as const;
  const broken = { ...quiet, state: 'error', error: { kind: 'auth', message: 'The password was refused.' } } as const;
  const old = () => ({ ...everything(), accounts: [account], mailboxes: [inbox], sync: [quiet] });
  /** Answers the first question of this kind that is still open. */
  const answer = async (a: object, method = 'app.bootstrap', which = 0) => {
    const open = engine.asked!.filter((q) => q.method === method)[which]!;
    engine.asked!.splice(engine.asked!.indexOf(open), 1);
    open.answer(a);
    await settle();
  };
  beforeEach(async () => {
    Object.assign(engine, { stored: { conversations: false, undo_send_secs: 5 }, waiting: [], asked: null });
    await app.start();
    engine.asked = [];
  });

  it('is believed rather than an answer from before that', async () => {
    const loaded = app.reload();
    engine.tell({ type: 'sync', status: broken });
    engine.tell({ type: 'counts', counts: [{ mailbox_id: 5, total: 8, unread: 3 }], tabs: [] });
    engine.tell({ type: 'outbox', item: { id: 9, state: 'waiting', rejected: [] as OutboxItem['rejected'] } as OutboxItem });
    await answer(old());
    await loaded;
    expect(app.sync.get(1)?.state).toBe('error');
    expect(app.mailboxById.get(5)).toMatchObject({ total: 8, unread: 3 });
    expect(app.outbox.map((o) => o.id)).toEqual([9]);
    // The next answer knows all of that, or something newer.
    void app.reload();
    await answer(old());
    expect(app.sync.get(1)?.state).toBe('idle');
    expect(app.outbox).toEqual([]);
  });

  it('may answer two questions the wrong way round', async () => {
    engine.tell({ type: 'accounts_changed' });
    engine.tell({ type: 'accounts_changed' });
    await answer({ ...old(), accounts: [account, { id: 2, enabled: true }] }, 'app.bootstrap', 1);
    await answer(old());
    expect(app.accounts).toHaveLength(2);
    engine.tell({ type: 'mailboxes_changed' });
    engine.tell({ type: 'mailboxes_changed' });
    await answer([inbox, { ...inbox, id: 6 }], 'mailboxes.list', 1);
    await answer([inbox], 'mailboxes.list');
    expect(app.mailboxes).toHaveLength(2);
  });

  it('does not lose a new folder to an answer from before it was made', async () => {
    engine.tell({ type: 'accounts_changed' });
    engine.tell({ type: 'mailboxes_changed' });
    await answer([inbox, { ...inbox, id: 6 }], 'mailboxes.list');
    engine.tell({ type: 'counts', counts: [{ mailbox_id: 6, total: 1, unread: 1 }], tabs: [] });
    await answer(old());
    expect(app.mailboxes.map((m) => [m.id, m.total])).toEqual([[5, 7], [6, 1]]);
  });

  it('does not undo with a change of the user what somebody else has changed just before', async () => {
    // The engine gets all settings each time, and which one has changed is only in an answer that is still on its way.
    engine.tell({ type: 'settings_changed' });
    const saved = app.save({ conversations: true });
    expect(app.settings.conversations).toBe(true);
    await answer({ ...old(), settings: { conversations: false, undo_send_secs: 30 } });
    engine.waiting.shift()!();
    await saved;
    expect(engine.stored).toEqual({ conversations: true, undo_send_secs: 30 });
    expect(app.settings).toEqual(engine.stored);
  });

  it('is heard about what somebody else changes while a change of the user is saved', async () => {
    const saved = app.save({ conversations: true });
    await settle();
    // Done, and then something else as well. The answer to the first is still on its way.
    engine.tell({ type: 'settings_changed' });
    engine.waiting.shift()!();
    await saved;
    await answer({ ...old(), settings: { conversations: true, undo_send_secs: 30 } });
    expect(app.settings).toEqual({ conversations: true, undo_send_secs: 30 });
  });

  it('is asked once more if nobody can tell which of two answers is newer', async () => {
    const saved = app.save({ conversations: true });
    await settle();
    engine.tell({ type: 'settings_changed' });
    await answer({ ...old(), settings: { conversations: true, undo_send_secs: 30 } });
    engine.waiting.shift()!();
    await saved;
    await answer({ ...old(), settings: { conversations: true, undo_send_secs: 30 } });
    expect(app.settings).toEqual({ conversations: true, undo_send_secs: 30 });
    void app.save({ conversations: false });
    await settle();
    engine.waiting.shift()!();
    await settle();
    expect(engine.stored).toEqual({ conversations: false, undo_send_secs: 30 });
  });

  it('stays locked, whatever it was asked before', async () => {
    void app.reload();
    engine.tell({ type: 'locked' });
    await answer(old());
    expect(app.phase).toBe('locked');
    expect(app.accounts).toEqual([]);
    const opened = app.unlock('correct horse');
    engine.tell({ type: 'unlocked' });
    await answer(old(), 'app.unlock');
    await opened;
    expect(app.phase).toBe('open');
  });
});
