import { describe, expect, it } from 'vitest';
import type { Message, OutboxItem, SyncStatus } from '$lib/ipc/client';
import { app } from './app.svelte';
import { choices, filed, leaving, shared, stop, trouble } from './outbox';

const item = (change: Partial<OutboxItem>): OutboxItem => ({ id: 1, account_id: 1, thread_id: 1, to: [], subject: '', state: 'scheduled', send_at: 0, attempts: 0, error: null, rejected: [], ...change });

describe('trouble', () => {
  it('is silent while a message is on its way or has arrived', () => {
    for (const state of ['scheduled', 'sending', 'sent', 'cancelled'] as const) expect(trouble(item({ state })), state).toBeNull();
  });
  it('never claims that a message was not sent when that is unknown', () => {
    const t = trouble(item({ state: 'uncertain', error: { kind: 'uncertain', message: 'x' } }))!;
    expect(t.title).toBe('Perhaps not sent');
    expect(t.tone).toBe('warn');
  });
  it('speaks of the server only if it is about more than the connection', () => {
    const error = { kind: 'network', message: 'smtp.example refused the connection on port 465' } as const;
    const status = (state: SyncStatus['state']) => (app.sync = new Map([[1, { account_id: 1, state, error: state === 'offline' ? error : null } as SyncStatus]]));
    status('offline');
    expect(trouble(item({ state: 'waiting', error }))!.text).toBe('It goes out as soon as there is a connection.');
    expect(trouble(item({ state: 'waiting', error: { kind: 'auth', message: 'The password was refused' } }))!.text).toBe('The password was refused. It goes out as soon as that is put right.');
    status('idle');
    expect(trouble(item({ state: 'waiting', error }))!.text).toBe('smtp.example refused the connection on port 465. Postrider tries again by itself.');
  });
  it('names who did not get it, and that the others did', () => {
    const rejected = [{ email: 'a@x.example', code: 550, message: '5.1.1 No such user' }];
    expect(trouble(item({ state: 'sent', rejected }))).toEqual({ tone: 'danger', title: 'Not delivered to a@x.example', text: 'The server said “5.1.1 No such user”. Everybody else has it.' });
    expect(trouble(item({ state: 'sent', rejected: [...rejected, { ...rejected[0]!, email: 'b@x.example' }] }))!.title).toBe('Not delivered to a@x.example, b@x.example');
  });
});

describe('a message that has been sent', () => {
  const message = (state: OutboxItem['state'] | null, mailbox_ids: number[]) => ({ outbox: state && item({ state }), mailbox_ids }) as Message;
  it('is like any other, but cannot be filed before it is in Sent', () => {
    expect([leaving(message('sent', [])), filed(message('sent', []))]).toEqual([false, false]);
    // Somebody did not get it, and that is still to be settled.
    expect([leaving(message('sent', [4])), filed(message('sent', [4]))]).toEqual([false, true]);
    expect([leaving(message(null, [4])), filed(message(null, [4]))]).toEqual([false, true]);
    for (const state of ['scheduled', 'sending', 'waiting', 'failed', 'uncertain'] as const) expect([leaving(message(state, [])), filed(message(state, []))], state).toEqual([true, false]);
  });
});

describe('what can be done about mail on its way out', () => {
  const labels = (change: Partial<OutboxItem>) => choices(item(change)).map((c) => c.label);
  const rejected = [{ email: 'a@x.example', code: 550, message: '5.1.1 No such user' }];
  it('never stops what somebody may have already', () => {
    for (const state of ['sending', 'uncertain', 'sent', 'cancelled'] as const) expect(choices(item({ state, rejected })), state).not.toContain(stop);
    for (const state of ['scheduled', 'waiting', 'failed'] as const) expect(choices(item({ state })), state).toContain(stop);
  });
  it('depends on how far it has come', () => {
    expect(labels({ state: 'scheduled' })).toEqual(['Send now', 'Do not send']);
    expect(labels({ state: 'waiting' })).toEqual(['Try now', 'Do not send']);
    expect(labels({ state: 'uncertain' })).toEqual(['It did arrive', 'Send again']);
    expect(labels({ state: 'sent', rejected })).toEqual(['Try them again', 'Dismiss']);
    expect(labels({ state: 'sending' })).toEqual([]);
  });
  it('is offered for several only if it is possible for each of them', () => {
    const all = [item({ id: 1, state: 'waiting' }), item({ id: 2, state: 'scheduled' }), item({ id: 3, state: 'uncertain' })];
    expect(shared([1, 2], all)).toEqual([stop]);
    expect(shared([1, 2, 3], all)).toEqual([]);
    expect(shared([1, 4], all)).toEqual([]);
    expect(shared([], all)).toEqual([]);
  });
});
