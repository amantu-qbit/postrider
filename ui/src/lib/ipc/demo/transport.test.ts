// The demo has to behave like the real engine, or the interface is only tested against something easier.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { connect, rpc } from '../client';
import { SLOW } from './transport';

let log: string[];
beforeEach(async () => {
  history.replaceState(null, '', '?still');
  log = [];
  await connect((e) => log.push(e.type));
});

describe('an engine that takes its time', () => {
  it('tells what has changed before it answers', async () => {
    const { settings } = await rpc('app.bootstrap');
    const started = Date.now();
    await rpc('settings.set', { ...settings, theme: 'dark' }).then(() => log.push('answer'));
    expect(log).toEqual(['settings_changed', 'answer']);
    expect(Date.now() - started).toBeGreaterThanOrEqual(SLOW - 10);
  });

  it('answers with what was true when the answer was written', async () => {
    const { id } = await rpc('mailboxes.create', { account_id: 1, name: 'Garden', parent_id: null, kind: 'label', color: null });
    const name = async () => (await rpc('mailboxes.list')).find((b) => b.id === id)?.name;
    const early = name();
    const change = rpc('mailboxes.update', { mailbox_id: id, name: 'Allotment', color: null, hidden: null, synced: null, role: null, parent_id: null });
    expect(await early).toBe('Garden');
    await change;
    expect(await name()).toBe('Allotment');
  });

  it('takes just as long to say that something went wrong', async () => {
    window.demo.fail('mailboxes.list', { kind: 'storage', message: 'The disk is full' });
    vi.useFakeTimers();
    try {
      let said: unknown;
      void rpc('mailboxes.list').catch((e: unknown) => { said = e; });
      await vi.advanceTimersByTimeAsync(SLOW - 1);
      expect(said).toBeUndefined();
      await vi.advanceTimersByTimeAsync(1);
      expect(said).toMatchObject({ kind: 'storage' });
    } finally {
      vi.useRealTimers();
    }
  });
});
