import { connect } from '$lib/ipc/client';
import { beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { ContactList, PAGE } from './contacts.svelte';

beforeAll(() => {
  history.replaceState(null, '', '?full&still');
  return connect(() => {});
});
const list = new ContactList();
beforeEach(() => list.want({ text: '', kind: 'all' }));
const asked = () => window.demo.calls.filter((c) => c.method === 'contacts.list').map((c) => (c.params as { offset: number }).offset);
const names = (from: number, to: number) => list.rows!.slice(from, to).map((c) => c?.email);

describe('contacts', () => {
  it('come in pages, and only where somebody is looking', async () => {
    const all = list.rows!.length;
    expect(all).toBeGreaterThan(10_000);
    expect(Object.keys(list.rows!)).toHaveLength(PAGE);
    const before = asked().length;
    await list.look(5, 20);
    expect(asked()).toHaveLength(before);
    // Straight to the end, without everything in between.
    await list.look(all - 10, all - 1);
    expect(asked().slice(before)).toEqual([Math.floor((all - 1) / PAGE) * PAGE]);
    expect(list.rows).toHaveLength(all);
    expect(list.rows![all - 1]).toBeDefined();
    expect(list.rows![PAGE]).toBeUndefined();
    // Across the border of two pages.
    await list.look(2 * PAGE - 5, 2 * PAGE + 5);
    const { items } = await window.demo.ask('contacts.list', { text: '', kind: 'all', offset: 2 * PAGE - 5, limit: 11 });
    expect(names(2 * PAGE - 5, 2 * PAGE + 6)).toEqual(items.map((c) => c.email));
  });

  it('are not asked for twice while the first answer is on its way', async () => {
    const before = asked().length;
    const both = [list.look(PAGE, PAGE + 9), list.look(PAGE + 1, PAGE + 10)];
    await Promise.all(both);
    expect(asked().slice(before)).toEqual([PAGE]);
  });

  it('are those who were asked for last, in whatever order the answers come', async () => {
    window.demo.hold('contacts.list');
    const first = list.want({ text: 'dana', kind: 'all' });
    window.demo.release('contacts.list');
    window.demo.hold('contacts.list');
    const second = list.want({ text: 'kofi', kind: 'all' });
    await first;
    // The old ones stay until there is an answer.
    expect(list.rows!.length).toBeGreaterThan(10_000);
    window.demo.release('contacts.list');
    await second;
    expect(list.rows!.every((c) => c?.email.includes('kofi') || c?.name.includes('Kofi'))).toBe(true);
  });

  it('are asked for again where somebody is looking when one of them changes, and nobody disappears meanwhile', async () => {
    const all = list.rows!.length;
    await list.look(PAGE - 3, PAGE + 3);
    const gone = list.rows![PAGE]!;
    await window.demo.ask('contacts.delete', { contact_id: gone.id });
    const seen: number[] = [];
    const watch = setInterval(() => seen.push(list.rows!.slice(PAGE - 3, PAGE + 3).filter(Boolean).length), 5);
    await list.again();
    clearInterval(watch);
    expect(new Set(seen)).toEqual(new Set([6]));
    expect(list.rows).toHaveLength(all - 1);
    expect(list.at(gone.id)).toBe(-1);
  });

  it('leave at once when they are deleted, and everybody behind them moves up', async () => {
    const [a, b] = [list.rows![3]!, list.rows![4]!];
    list.drop(a.id);
    expect(list.rows![3]).toBe(b);
    list.drop(a.id);
    expect(list.at(b.id)).toBe(3);
  });

  it('can be asked for again after a failure, and the ones that are there stay', async () => {
    window.demo.fail('contacts.list', { kind: 'storage', message: 'The disk is full' });
    await list.look(3 * PAGE, 3 * PAGE + 9);
    expect(list.error?.message).toBe('The disk is full');
    expect(list.rows![0]).toBeDefined();
    await list.look(3 * PAGE, 3 * PAGE + 9);
    expect(list.error).toBeNull();
    expect(list.rows![3 * PAGE]).toBeDefined();
  });

  it('can be nobody', async () => {
    await list.want({ text: 'nobody of that name', kind: 'all' });
    expect(list.rows).toEqual([]);
    const before = asked().length;
    await list.look(0, 0);
    expect(asked()).toHaveLength(before);
  });
});
