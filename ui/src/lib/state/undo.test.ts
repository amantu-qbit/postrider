import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toasts } from './ui.svelte';
import { begin, beyondUndo, forgetAll, offerUndo, undoLast, type Undoable } from './undo';

const undone = vi.hoisted(() => [] as unknown[]);
vi.mock('$lib/ipc/client', async (original) => ({
  ...(await original<object>()),
  rpc: async (method: string, params: { action_id?: number }) => {
    if (method === 'actions.undo') undone.push(params.action_id);
    return {};
  },
}));
const offline = { kind: 'network', message: 'There is no connection.' };
const said = () => toasts.items.map((t) => t.text);
/** The button of the toast with this text. It can be pressed just when the next one takes its place. */
const button = (text: string) => toasts.items.find((t) => t.text === text)!.action!.run;
const press = (text: string) => button(text)();
/** Something that is done at once. */
const report = (text: string | null, token: number) => begin().report(text, [token]);

const back = vi.fn(async () => {});
const deleteFilter = (work: Promise<unknown> = Promise.resolve()) => offerUndo(work, 'Filter deleted', back, 'Filter is back');
beforeEach(() => { undone.length = 0; back.mockClear(); toasts.clear(); forgetAll(); });

describe('what is done', () => {
  it('is taken back last things first, whatever it was, then what was done before', async () => {
    report('Conversation archived', 7);
    await deleteFilter();
    undoLast();
    expect(back).toHaveBeenCalledOnce();
    expect(undone).toEqual([]);
    undoLast();
    expect(back).toHaveBeenCalledOnce();
    expect(undone).toEqual([7]);
    // What comes back may be anywhere, so it is said.
    await vi.waitFor(() => expect(said()).toContain('Undone: Conversation archived'));
    undoLast();
    expect(undone).toEqual([7]);
    expect(said()).toContain('Nothing to undo');
  });

  it('is remembered for some steps, and not for ever', () => {
    for (let n = 1; n <= 30; n++) report(null, n);
    for (let n = 1; n <= 30; n++) undoLast();
    expect(undone).toEqual(Array.from({ length: 20 }, (_, i) => 30 - i));
  });

  it('is still known when something older is taken back by its button', async () => {
    report('Conversation archived', 7);
    const bringBack = button('Conversation archived');
    await deleteFilter();
    bringBack();
    expect(undone).toEqual([7]);
    undoLast();
    expect(back).toHaveBeenCalledOnce();
    await vi.waitFor(() => expect(said()).toEqual(['Filter is back']));

    await deleteFilter();
    const restore = button('Filter deleted');
    report('Conversation archived', 8);
    restore();
    undoLast();
    expect(undone).toEqual([7, 8]);
    undoLast();
    expect(undone).toEqual([7, 8]);
    expect(back).toHaveBeenCalledTimes(2);
  });

  it('is what the note is about that stays, whichever answer comes first', async () => {
    const [first, second] = [begin(), begin()];
    second.report('Conversation deleted', [8]);
    first.report('Conversation archived', [7]);
    expect(said()).toEqual(['Conversation deleted']);
    // The key knows both of them.
    undoLast();
    const third = begin();
    third.report('Conversation moved to Work', [9]);
    await vi.waitFor(() => expect(undone).toEqual([8]));
    await Promise.resolve();
    expect(said()).toEqual(['Conversation moved to Work']);
    press('Conversation moved to Work');
    undoLast();
    expect(undone).toEqual([8, 9, 7]);
  });

  it('is not given up if it could not be brought back', async () => {
    vi.useFakeTimers();
    back.mockRejectedValueOnce(offline);
    await deleteFilter();
    press('Filter deleted');
    await vi.advanceTimersByTimeAsync(60_000);
    expect(said()).toEqual(['That could not be undone. There is no connection.']);
    undoLast();
    await vi.advanceTimersByTimeAsync(0);
    expect(back).toHaveBeenCalledTimes(2);
    expect(said()).toEqual(['Filter is back']);
    vi.useRealTimers();
  });

  it('goes before something older that could not be brought back', async () => {
    back.mockRejectedValueOnce(offline);
    await deleteFilter();
    press('Filter deleted');
    report('Conversation archived', 9);
    await vi.waitFor(() => expect(toasts.items.some((t) => t.error)).toBe(true));
    undoLast();
    expect(undone).toEqual([9]);
    expect(back).toHaveBeenCalledOnce();
    undoLast();
    expect(back).toHaveBeenCalledTimes(2);
  });

  it('goes before something older again if it could not be brought back', async () => {
    report('Conversation archived', 7);
    back.mockRejectedValueOnce(offline);
    await deleteFilter();
    undoLast();
    await vi.waitFor(() => expect(toasts.items.some((t) => t.error)).toBe(true));
    undoLast();
    expect(back).toHaveBeenCalledTimes(2);
    expect(undone).toEqual([]);
  });

  it('is not replaced by something older if nothing brings it back', () => {
    report('Conversation archived', 7);
    begin().report('Conversation deleted', [null]);
    undoLast();
    report('Conversation archived', 8);
    beyondUndo();
    undoLast();
    expect(undone).toEqual([]);
    expect(said()).toContain('Nothing to undo');
  });

  it('is off the key once it has gone, and what was done after it is not', () => {
    const message = begin();
    message.done(back);
    message.forget();
    undoLast();
    expect(said()).toEqual(['Nothing to undo']);

    const other = begin();
    other.done(back);
    report('Conversation archived', 7);
    other.forget();
    undoLast();
    expect(undone).toEqual([7]);
    expect(back).not.toHaveBeenCalled();
  });
});

describe('what has no answer yet', () => {
  /** Every order in which this many things can be begun one after the other, and be answered. `+1`: the first one begins. */
  function* orders(count: number, so: string[] = [], begun = 0, open: number[] = []): Generator<string[]> {
    if (begun === count && open.length === 0) yield so;
    if (begun < count) yield* orders(count, [...so, `+${begun + 1}`], begun + 1, [...open, begun + 1]);
    for (const n of open) yield* orders(count, [...so, `-${n}`], begun, open.filter((o) => o !== n));
  }

  it.each([1, 3])('is taken back when it comes, whatever the order of the answers (%i times pressed)', async (presses) => {
    let tried = 0;
    for (const order of orders(3)) for (let at = 0; at <= order.length; at++) for (let failing = 0; failing < 8; failing++) {
      forgetAll();
      undone.length = 0;
      const fails = (n: number) => (failing & (1 << (n - 1))) !== 0;
      const all = new Map<number, ReturnType<typeof begin>>();
      /** What the key is about each time: the last one that was begun and has not failed. As long as that has no answer, pressing it again means the same. */
      const meant: number[] = [];
      const alive: number[] = [];
      const answered = new Set<number>();
      const key = () => {
        for (let i = 0; i < presses; i++) {
          const waits = meant.length > 0 && !answered.has(meant.at(-1)!);
          if (!waits && alive.length > 0) meant.push(alive.pop()!);
          undoLast();
        }
      };
      order.forEach((step, i) => {
        if (i === at) key();
        const n = Number(step.slice(1));
        if (step.startsWith('+')) { all.set(n, begin()); alive.push(n); return; }
        answered.add(n);
        // Whoever has pressed the key for something that fails does not mean what was done before that either.
        if (fails(n) && meant.includes(n)) alive.splice(0, alive.filter((a) => a < n).length);
        else if (fails(n)) alive.splice(alive.indexOf(n), 1);
        else all.get(n)!.report(null, [n]);
        all.get(n)!.end();
      });
      if (at === order.length) key();
      const what = `${order.slice(0, at).join(' ')} Z ${order.slice(at).join(' ')}, failing: ${[1, 2, 3].filter(fails).join(' ') || 'none'}`;
      expect(undone, what).toEqual(meant.filter((n) => !fails(n)));
      tried++;
    }
    expect(tried).toBe(15 * 7 * 8);
  });

  it('is said to be taken back only by what comes back', async () => {
    let answer = () => {};
    const work = deleteFilter(new Promise<void>((done) => (answer = done)));
    undoLast();
    undoLast();
    expect(back).not.toHaveBeenCalled();
    answer();
    await work;
    await vi.waitFor(() => expect(said()).toEqual(['Filter is back']));
    expect(back).toHaveBeenCalledOnce();
  });

  it.each([
    ['tokens', (doing: Undoable) => doing.report('Conversation archived', [7])],
    ['a call', (doing: Undoable) => doing.offer('Filter deleted', () => new Promise(() => {}), 'Filter is back')],
  ])('takes no other message off the screen if %s took it back at once', (_, finish) => {
    // Two that stay, and one that would make room for the next.
    const others = ['One', 'Two', 'Three'];
    for (const text of others) toasts.show(text, { seconds: text === 'Three' ? 6 : 0 });
    const doing = begin();
    undoLast();
    finish(doing);
    expect(said()).toEqual(others);
  });

  it('leaves the failure to be shown, and nothing else', async () => {
    report('Conversation archived', 7);
    toasts.clear();
    const work = deleteFilter(Promise.reject(offline));
    undoLast();
    await expect(work).rejects.toBe(offline);
    // The user pressed it once more, because nothing seemed to happen.
    undoLast();
    expect([back.mock.calls, undone]).toEqual([[], []]);
    expect(said()).toEqual(['Nothing to undo']);
  });

  it('leaves the key to what was done before if it fails without that', async () => {
    report('Conversation archived', 7);
    await expect(deleteFilter(Promise.reject(offline))).rejects.toBe(offline);
    undoLast();
    expect(undone).toEqual([7]);
  });

  it('is said to stay if nothing brings it back', () => {
    report('Conversation archived', 7);
    toasts.clear();
    const doing = begin();
    undoLast();
    doing.report('Conversation deleted', [null]);
    expect(said()).toEqual(['Conversation deleted. That cannot be undone.']);
    expect(undone).toEqual([]);
  });

  it('is stopped at once if it can be, and only once', () => {
    report('Conversation archived', 7);
    const stop = vi.fn(() => doing.end());
    const doing = begin(stop);
    undoLast();
    undoLast();
    expect(stop).toHaveBeenCalledOnce();
    expect(undone).toEqual([]);
  });

  it('is not left without a word if that takes a while', async () => {
    vi.useFakeTimers();
    const doing = begin();
    undoLast();
    undoLast();
    await vi.advanceTimersByTimeAsync(900);
    expect(said()).toEqual([]);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(said()).toEqual(['Will be undone as soon as it is finished']);
    doing.report('Filter applied to 12 conversations', [8]);
    expect(said()).toEqual([]);
    expect(undone).toEqual([8]);
    vi.useRealTimers();
  });
});
