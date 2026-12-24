import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ThreadPage, ThreadRow, View } from '$lib/ipc/client';
import { list } from './list.svelte';
import { selection } from './ui.svelte';

const engine = vi.hoisted(() => ({ ids: [] as number[], newest: 1, calls: 0 }));
vi.mock('$lib/ipc/client', async (original) => ({
  ...(await original<object>()),
  rpc: (_: string, { view, offset, limit }: { view: View; offset: number; limit: number }) => {
    engine.calls++;
    return Promise.resolve<ThreadPage>({
      total: engine.ids.length, unread: 0, coverage: 'complete', up_to: engine.newest, query_error: null,
      items: engine.ids.slice(offset, offset + limit).map((id) => (view.type === 'outbox' ? { id: Math.floor(id / 10), outbox_id: id } : { id, outbox_id: null }) as ThreadRow),
    });
  },
}));
const inbox: View = { type: 'role', role: 'inbox', account_id: null, category: null };
const settle = () => new Promise((r) => setTimeout(r));
const chosen = () => [...selection.ids].sort((a, b) => a - b);

beforeEach(async () => {
  engine.ids = Array.from({ length: 3000 }, (_, i) => i + 1);
  engine.newest = 70;
  list.clear();
  selection.clear();
  list.open(inbox);
  list.show(0, 17);
  await settle();
});

describe('the selection', () => {
  it('forgets what has left the list', async () => {
    selection.set([3, 7, 12]);
    // Seven was archived on the phone. An action here must not touch it any more.
    engine.ids = [9001, ...engine.ids.filter((id) => id !== 7)];
    await list.refresh();
    expect(chosen()).toEqual([3, 12]);
  });

  it('keeps what was only scrolled past', async () => {
    selection.set([3, 7]);
    for (let first = 0; first < 2000; first += 100) { list.show(first, first + 17); await settle(); }
    await list.refresh();
    expect(chosen()).toEqual([3, 7]);
  });

  it('chooses everything between two rows, wherever they have moved to and whether they are loaded or not', async () => {
    selection.anchor = 4;
    selection.toggle(5);
    engine.ids = [9001, 9002, ...engine.ids];
    await list.refresh();
    expect(selection.anchor).toBe(6);
    list.show(1500, 1517);
    await settle();
    await selection.span(1502, true);
    expect(chosen()).toEqual(Array.from({ length: 1497 }, (_, i) => i + 5));
    // And the way back, without the row where it started.
    selection.anchor = 1502;
    await selection.span(1498, false);
    expect(chosen()).toHaveLength(1492);
  });

  it('does not go on choosing after it was cleared', async () => {
    selection.anchor = 0;
    list.show(2900, 2917);
    await settle();
    const span = selection.span(2910, true);
    selection.clear();
    await span;
    expect(chosen()).toEqual([]);
  });

  it('means everything that was there when everything was chosen', async () => {
    selection.everything = list.everything();
    expect(selection.has(2999)).toBe(true);
    engine.newest = 80;
    engine.ids = [9001, ...engine.ids];
    await list.refresh();
    expect(selection.everything).toEqual({ type: 'everything', view: inbox, up_to: 70 });
    // Taking one away leaves those that are ticked on the screen.
    selection.set([1, 2, 3]);
    selection.toggle(2);
    expect(selection.all).toBe(false);
    expect(chosen()).toEqual([1, 3]);
  });

  it('chooses single messages where they wait to be sent', async () => {
    engine.ids = [71, 72, 85];
    list.open({ type: 'outbox', account_id: null });
    await settle();
    const [first, second] = [list.row(0)!, list.row(1)!];
    selection.toggle(list.key(second));
    expect(selection.has(list.key(second))).toBe(true);
    expect(selection.has(list.key(first))).toBe(false);
  });
});
