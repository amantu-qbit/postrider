import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ThreadPage, ThreadRow, View } from '$lib/ipc/client';
import { Cursor } from './cursor.svelte';
import { ThreadList } from './list.svelte';

const inbox: View = { type: 'role', role: 'inbox', account_id: null, category: null };
const settle = () => new Promise((r) => setTimeout(r));

let ids: number[];
let answers: (() => void)[] | null;
let list: ThreadList;
let cursor: Cursor;
beforeEach(async () => {
  ids = Array.from({ length: 5000 }, (_, i) => i + 1);
  answers = null;
  list = new ThreadList((view, offset, limit) => {
    const page: ThreadPage = {
      total: ids.length, unread: 0, coverage: 'complete', up_to: 1, query_error: null,
      // In the outbox the first digits are the conversation.
      items: ids.slice(offset, offset + limit).map((id) => (view.type === 'outbox' ? { id: Math.floor(id / 10), outbox_id: id } : { id, outbox_id: null }) as ThreadRow),
    };
    return new Promise((done) => { if (answers) answers.push(() => done(page)); else done(page); });
  });
  cursor = new Cursor(list);
  // What the views do.
  cursor.reveal = (i) => list.show(i, i + 17);
  list.open(inbox);
  list.show(0, 17);
  await settle();
});
/** The list has changed, and the views have noticed. */
async function change(to: number[]): Promise<void> {
  ids = to;
  await list.refresh();
  cursor.settle();
}

describe('the row the keyboard is on', () => {
  it('starts at the first one and stops at the ends', () => {
    cursor.move(1);
    expect(cursor.id).toBe(1);
    cursor.move(-1);
    expect(cursor.id).toBe(1);
    cursor.move(1);
    expect(cursor.id).toBe(2);
  });

  it('goes back to what comes back, one after the other', async () => {
    cursor.take(4);
    const first = cursor.mark();
    await change(ids.filter((id) => id !== 5));
    expect(cursor.id).toBe(6);
    const second = cursor.mark();
    await change(ids.filter((id) => id !== 6));
    expect(cursor.id).toBe(7);
    // Whoever is quick means what is about to come back.
    second();
    expect(cursor.id).toBe(6);
    await change([1, 2, 3, 4, 6, ...ids.slice(4)]);
    second();
    cursor.settle();
    expect(cursor.id).toBe(6);
    await change([1, 2, 3, 4, 5, ...ids.slice(4)]);
    first();
    cursor.settle();
    expect([cursor.id, cursor.index]).toEqual([5, 4]);
    cursor.move(1);
    expect(cursor.id).toBe(6);
  });

  it('stays where the user has put it, whatever comes back', async () => {
    cursor.take(4);
    const back = cursor.mark();
    await change(ids.filter((id) => id !== 5));
    cursor.move(1);
    await change([1, 2, 3, 4, 5, ...ids.slice(4)]);
    back();
    expect(cursor.id).toBe(7);
    // In another list its row means nothing.
    const there = cursor.mark();
    cursor.clear();
    there();
    expect(cursor.id).toBe(null);
  });

  it('is on the neighbour if nothing comes back after all', async () => {
    cursor.take(4);
    const back = cursor.mark();
    await change(ids.filter((id) => id !== 5));
    back();
    cursor.settle();
    expect(cursor.id).toBe(6);
  });

  it('goes on from where it was after the user has scrolled far away', async () => {
    cursor.take(4);
    for (let first = 0; first < 3000; first += 100) { list.show(first, first + 17); await settle(); cursor.settle(); }
    await change([9001, ...ids]);
    expect(cursor.id).toBe(5);
    // Enter opens what is marked, and that is still known.
    expect(list.row(cursor.index)?.id).toBe(5);
    cursor.move(1);
    await settle();
    cursor.settle();
    expect(cursor.id).toBe(6);
  });

  it('goes to a row that has to be loaded, and means nothing until it is there', async () => {
    cursor.take(0);
    answers = [];
    cursor.set(4999);
    // The old one is off the screen, so no key may act on it.
    expect(cursor.id).toBeNull();
    cursor.move(-1);
    for (const answer of answers) answer();
    await settle();
    cursor.settle();
    expect(cursor.id).toBe(4999);
    expect(cursor.index).toBe(4998);
  });

  it('marks the first row as soon as there is one', async () => {
    const slow = new ThreadList(() => new Promise((done) => { answers = [() => done({ total: 2, unread: 0, coverage: 'complete', up_to: 1, query_error: null, items: [{ id: 7 }, { id: 8 }] as ThreadRow[] })]; }));
    const early = new Cursor(slow);
    slow.open(inbox);
    early.move(1);
    expect(early.id).toBeNull();
    answers![0]!();
    await settle();
    early.settle();
    expect(early.id).toBe(7);
  });

  it('takes the row that moved into its place, also at the end', async () => {
    cursor.take(3);
    await change(ids.filter((id) => id !== 4));
    expect(cursor.id).toBe(5);
    await change([1, 2, 3]);
    expect(cursor.id).toBe(3);
    await change([]);
    expect(cursor.id).toBeNull();
    await change([1]);
    cursor.move(1);
    expect(cursor.id).toBe(1);
  });

  it('stays with its conversation when others arrive', async () => {
    cursor.take(3);
    await change([9001, 9002, ...ids]);
    expect(cursor.id).toBe(4);
    expect(cursor.index).toBe(5);
  });

  it('tells two messages of one conversation apart', async () => {
    ids = [71, 72, 85];
    list.open({ type: 'outbox', account_id: null });
    cursor.clear();
    await settle();
    cursor.move(1);
    cursor.move(1);
    expect([cursor.index, cursor.id]).toEqual([1, 7]);
    // Opening it does not move the mark to the other one.
    cursor.id = 7;
    expect(cursor.index).toBe(1);
    cursor.move(1);
    expect([cursor.index, cursor.id]).toEqual([2, 8]);
  });

  it('brings a conversation into view that is reached from another one', () => {
    const reveal = vi.fn();
    cursor.reveal = reveal;
    cursor.id = 30;
    expect(cursor.index).toBe(29);
    expect(reveal).toHaveBeenCalledWith(29);
    cursor.id = 777_777;
    expect(cursor.id).toBe(777_777);
    expect(cursor.index).toBe(-1);
  });
});
