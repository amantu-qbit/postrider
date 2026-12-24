import { beforeEach, describe, expect, it } from 'vitest';
import type { ThreadPage, ThreadRow, View } from '$lib/ipc/client';
import { PAGE, ThreadList } from './list.svelte';

const inbox: View = { type: 'role', role: 'inbox', account_id: null, category: null };
const starred: View = { type: 'starred', account_id: null };

/** A backend whose answers can be held back and released in any order. */
class Backend {
  ids: number[] = [];
  calls: { offset: number; limit: number; release: () => void; fail: () => void }[] = [];
  hold = false;
  newest = 1;
  /** Entries of the outbox are told apart by `outbox_id`. */
  waiting = false;
  fetch = (_: View, offset: number, limit: number): Promise<ThreadPage> => {
    // What is true now, whenever it gets there.
    const early: ThreadPage = {
      total: this.ids.length, unread: 0, coverage: 'complete', up_to: this.newest, query_error: null,
      items: this.ids.slice(offset, offset + limit).map((id) => (this.waiting ? { id: Math.floor(id / 10), outbox_id: id } : { id, outbox_id: null, account_id: 1 + (id % 2) }) as ThreadRow),
    };
    return new Promise((resolve, reject) => {
      const release = () => resolve(early);
      const fail = () => reject({ kind: 'storage', message: 'The disk is full' });
      this.calls.push({ offset, limit, release, fail });
      if (!this.hold) release();
    });
  };
}
const settle = () => new Promise((r) => setTimeout(r));

let b: Backend;
let l: ThreadList;
beforeEach(() => {
  b = new Backend();
  b.ids = Array.from({ length: 5000 }, (_, i) => i + 1);
  l = new ThreadList(b.fetch);
});

describe('ThreadList', () => {
  it('loads only what is visible and forgets distant pages', async () => {
    l.open(inbox);
    await settle();
    expect(l.total).toBe(5000);
    for (let first = 0; first < 4900; first += 40) {
      l.show(first, first + 30);
      await settle();
      expect(l.row(first)?.id).toBe(first + 1);
      expect(l.row(first + 30)?.id).toBe(first + 31);
    }
    expect(l.pages.size).toBeLessThanOrEqual(12);
  });

  it('has the next rows before the user gets there', async () => {
    l.open(inbox);
    l.show(0, 20);
    await settle();
    expect(l.row(PAGE)).toBeUndefined();
    l.show(20, 40);
    await settle();
    expect(l.row(PAGE)?.id).toBe(PAGE + 1);
  });

  it('shows what it knows while it asks again', async () => {
    l.open(inbox);
    l.show(40, 60);
    await settle();
    b.ids = b.ids.filter((id) => id !== 60);
    l.show(0, 20);
    await l.refresh();
    b.hold = true;
    l.show(50, 70);
    // Not a grey page, although one of these is gone. But nothing is done to rows nobody has looked at since.
    expect(l.row(55)?.id).toBe(56);
    expect([...l.loadedRows()].map((r) => r.id)).not.toContain(56);
    b.calls.at(-1)!.release();
    await settle();
    expect(l.row(59)?.id).toBe(61);
    expect([...l.loadedRows()].map((r) => r.id)).toContain(56);
  });

  it('ignores answers for a view that was left', async () => {
    b.hold = true;
    l.open(inbox);
    const old = b.calls[0]!;
    b.ids = [7];
    l.open(starred);
    b.calls[1]!.release();
    await settle();
    old.release();
    await settle();
    expect(l.total).toBe(1);
    expect(l.row(0)?.id).toBe(7);
  });

  it('ignores a page that was requested before a refresh', async () => {
    l.open(inbox);
    await settle();
    b.hold = true;
    l.show(PAGE, PAGE + 20);
    const stale = b.calls.at(-1)!;
    b.ids = b.ids.slice(1);
    void l.refresh();
    b.calls.at(-1)!.release();
    await settle();
    expect(l.row(PAGE)?.id).toBe(PAGE + 2);
    stale.release();
    await settle();
    expect(l.row(PAGE)?.id).toBe(PAGE + 2);
  });

  it('combines refreshes that arrive during a refresh', async () => {
    l.open(inbox);
    l.show(0, 20);
    await settle();
    b.hold = true;
    const before = b.calls.length;
    for (let i = 0; i < 20; i++) void l.refresh();
    b.hold = false;
    b.calls.at(-1)!.release();
    await settle();
    await settle();
    // The one that was running, and one for everything that has changed since it started.
    expect(b.calls.length - before).toBe(2);
  });

  it('fetches again what has changed during a refresh', async () => {
    l.open(inbox);
    await settle();
    // Something happens, and more happens before the list has come.
    for (let round = 1; round <= 3; round++) {
      b.hold = true;
      b.ids = b.ids.slice(1);
      void l.refresh();
      const first = b.calls.at(-1)!;
      b.ids = b.ids.slice(1);
      const again = l.refresh();
      b.hold = false;
      first.release();
      await again;
      expect(l.row(0)?.id, `round ${round}`).toBe(1 + 2 * round);
      expect(l.total).toBe(5000 - 2 * round);
    }
  });

  it('fetches again what has changed although the refresh before it went wrong', async () => {
    l.open(inbox);
    await settle();
    b.hold = true;
    void l.refresh();
    const first = b.calls.at(-1)!;
    b.ids = b.ids.slice(1);
    const again = l.refresh();
    b.hold = false;
    first.fail();
    await again;
    expect(l.row(0)?.id).toBe(2);
    expect(l.error).toBeNull();
  });

  it('loads what the user has scrolled to while a refresh was on its way', async () => {
    l.open(inbox);
    await settle();
    b.hold = true;
    void l.refresh();
    const refresh = b.calls.at(-1)!;
    b.hold = false;
    l.show(1000, 1020);
    await settle();
    refresh.release();
    await settle();
    expect(l.row(1000)?.id).toBe(1001);
    expect(l.row(1020)?.id).toBe(1021);
  });

  it('has every conversation once, also if the list has changed between two pages', async () => {
    l.open(inbox);
    l.show(0, 20);
    await settle();
    // New mail is there, and the event that says so is still on its way.
    b.ids = [9001, ...b.ids];
    l.show(PAGE - 10, PAGE + 10);
    await settle();
    const ids = [...l.loadedRows()].map((r) => r.id);
    expect(new Set(ids).size).toBe(ids.length);
    expect(l.row(PAGE)?.id).toBe(PAGE);
    await l.refresh();
    expect(l.row(PAGE - 1)?.id).toBe(PAGE - 1);
    expect(l.row(PAGE)?.id).toBe(PAGE);
  });

  it('keeps the viewport on the same conversations when mail arrives above it', async () => {
    l.open(inbox);
    await settle();
    l.show(120, 150);
    await settle();
    let shift = 0;
    l.onshift = (n) => (shift = n);
    b.ids = [9001, 9002, 9003, ...b.ids];
    await l.refresh();
    expect(shift).toBe(3);
  });

  it('keeps the viewport where it is when its first conversations have left', async () => {
    l.open(inbox);
    await settle();
    l.show(120, 150);
    await settle();
    let shift = 0;
    l.onshift = (n) => (shift = n);
    // Three came in at the top, and the first two on the screen were deleted.
    b.ids = [9001, 9002, 9003, ...b.ids.filter((id) => id !== 121 && id !== 122)];
    await l.refresh();
    expect(shift).toBe(3);
    expect(l.row(123)?.id).toBe(123);
  });

  it('finds the place again after more has come in than a page holds', async () => {
    l.open(inbox);
    await settle();
    l.show(120, 150);
    await settle();
    let shift = 0;
    l.onshift = (n) => (shift = n);
    b.ids = [...Array.from({ length: 700 }, (_, i) => 9001 + i), ...b.ids];
    await l.refresh();
    expect(shift).toBe(700);
    expect(l.row(820)?.id).toBe(121);
    expect(l.row(850)?.id).toBe(151);
  });

  it('shows the end of a list that has become shorter than where the user was', async () => {
    l.open(inbox);
    await settle();
    l.show(4000, 4030);
    await settle();
    b.ids = b.ids.slice(0, 130);
    await l.refresh();
    // The browser goes to the last row it has.
    l.show(100, 129);
    await settle();
    expect(l.row(129)?.id).toBe(130);
    expect(l.row(100)?.id).toBe(101);
  });

  it('knows nothing of rows beyond its end', async () => {
    l.open(inbox);
    l.show(4960, 4980);
    await settle();
    expect(l.at(4970)).toBe(4969);
    b.ids = b.ids.slice(0, 120);
    await l.refresh();
    expect(l.total).toBe(120);
    expect(l.at(4970)).toBe(-1);
    // Also where only its last page has become shorter, and nobody looks at that.
    l.show(100, 119);
    await settle();
    l.show(0, 20);
    b.ids = b.ids.slice(0, 110);
    await l.refresh();
    expect(l.at(115)).toBe(-1);
    expect(l.at(105)).toBe(104);
  });

  it('shows a row once that is there twice in an answer', async () => {
    // Two with one key would stop the whole page.
    b.ids = [1, 2, 2, 3];
    l.open(inbox);
    await settle();
    expect([0, 1, 2, 3].map((i) => l.row(i)?.id)).toEqual([1, 2, undefined, 3]);
  });

  it('does not move the viewport when it is at the top', async () => {
    l.open(inbox);
    await settle();
    let shifted = false;
    l.onshift = () => (shifted = true);
    b.ids = [9001, ...b.ids];
    await l.refresh();
    expect(shifted).toBe(false);
    expect(l.row(0)?.id).toBe(9001);
  });

  it('shows a recent view at once when returning to it', async () => {
    l.open(inbox);
    await settle();
    l.open(starred, 480);
    await settle();
    b.hold = true;
    l.open(inbox);
    expect(l.loaded).toBe(true);
    expect(l.row(0)?.id).toBe(1);
    expect(l.startScroll).toBe(480);
  });

  it('does not bring back the mail of an account that has been removed meanwhile', async () => {
    l.open(inbox);
    await settle();
    l.open(starred);
    await settle();
    l.keep(new Set([1, 2]));
    b.hold = true;
    l.open(inbox);
    expect(l.row(0)?.id).toBe(1);
    b.calls.at(-1)!.release();
    await settle();
    l.open(starred);
    l.keep(new Set([1]));
    l.open(inbox);
    expect(l.loaded).toBe(false);
  });

  it('does not mean mail that came after the list was shown', async () => {
    b.newest = 70;
    l.open(inbox);
    expect(l.everything()).toEqual({ type: 'everything', view: inbox, up_to: 0 });
    await settle();
    b.newest = 80;
    // Another page further down is read after new mail has arrived at the top.
    l.show(200, 230);
    await settle();
    expect(l.everything()).toEqual({ type: 'everything', view: inbox, up_to: 70 });
    l.show(0, 30);
    await l.refresh();
    expect(l.everything()).toEqual({ type: 'everything', view: inbox, up_to: 80 });
  });

  it('tells two messages of one conversation apart while they wait to be sent', async () => {
    b.waiting = true;
    // The first digits are the conversation.
    b.ids = [71, 72, 85];
    l.open({ type: 'scheduled', account_id: null });
    await settle();
    const rows = [0, 1, 2].map((i) => l.row(i)!);
    expect(rows.map((r) => r.id)).toEqual([7, 7, 8]);
    const keys = rows.map((r) => l.key(r));
    expect(new Set(keys).size).toBe(3);
    expect(keys.map((k) => l.at(k))).toEqual([0, 1, 2]);
    // The first one has been sent.
    b.ids = [72, 85];
    await l.refresh();
    expect(l.at(keys[0]!)).toBe(-1);
    expect(l.at(keys[1]!)).toBe(0);
  });

  it('says which conversations have left, and does not take those for gone that only moved on', async () => {
    l.open(inbox);
    await settle();
    const left: number[] = [];
    l.onleave = (keys) => left.push(...keys);
    // One was archived elsewhere, and new mail pushes the last ones of the page over its edge.
    b.ids = [9001, 9002, 9003, ...b.ids.filter((id) => id !== 7)];
    await l.refresh();
    expect(left).toEqual([7]);
    // At the end of the list there is nowhere left to go.
    b.ids = [9001, 1, 2];
    await l.refresh();
    expect(left).toContain(3);
    expect(left).toContain(9002);
    expect(left).not.toContain(1);
  });

  it('survives a list that became empty', async () => {
    l.open(inbox);
    await settle();
    l.show(200, 230);
    await settle();
    b.ids = [];
    await l.refresh();
    expect(l.total).toBe(0);
    expect(l.row(0)).toBeUndefined();
  });
});
