import type { ApiError, AppEvent, StoreState } from '../api.gen';
import type { Closing, Method, Req, Res, Transport } from '../client';
import { createEngine, type Puppets } from './engine';

/** `window.demo`: play the server, another device, or bad luck. For tests by hand and by script. */
export interface Stage extends Puppets {
  emit(e: AppEvent): void;
  /** The next calls of a method fail like this. */
  fail(method: Method, error: ApiError, times?: number): void;
  /** The next call of a method is answered with this, for example with what a hostile server made up. */
  answer<M extends Method>(method: M, result: Res<M>): void;
  /** Calls of a method get no answer until it is released. */
  hold(method: Method): void;
  release(method: Method): void;
  /** From now on calls of a method take this long, in milliseconds. */
  slow(method: Method, ms: number): void;
  /** What the next dialogs for files answer, one after the other. Without it they are closed without a choice, as with `null`. */
  choose(...answers: (string | string[] | null)[]): void;
  /** Every call made so far, newest last. */
  calls: { method: Method; params: unknown }[];
  /** With `shell`: files dropped on the window from outside. */
  drop(paths: string[], x: number, y: number): void;
  /** Another window of the same app asks for something. Not among the `calls`. */
  ask<M extends Method>(method: M, params: Req<M>): Promise<Res<M>>;
  /** The user closes the window. Resolves with whether it went, as the desktop does it. */
  close(): Promise<boolean>;
  /** How often automatic locking was put off. */
  active: number;
}

/** How long an answer takes in the slow mode, in milliseconds. */
export const SLOW = 150;
const pause = (ms: number) => new Promise((done) => setTimeout(done, ms));
/** No shared references, exactly like the real transport. */
const copy = (value: unknown): unknown => JSON.parse(JSON.stringify(value ?? null));

/**
 * Address parameters: `empty` first start, `full` years of use, `odd` mail that is difficult or hostile, `still` nothing happens by itself,
 * `store=locked` and so on, `shell` files come from the dialogs of a desktop shell and not from the browser,
 * `language=qps` as if it had been chosen in the settings, `slow` the order of the real engine.
 */
export function demo(): Transport {
  let handler: (e: AppEvent) => void = () => {};
  const flags = new URLSearchParams(location.search);
  // The real engine tells what has changed as soon as it has, while the call is still running. The answer
  // comes later, after other calls perhaps, and describes how things were when it was written.
  const slow = flags.has('slow') || '__SLOW__' in window || import.meta.env.MODE === 'test';
  const emit = (e: AppEvent) => void setTimeout(() => handler(e));
  const { handlers, puppets } = createEngine(emit, { empty: flags.has('empty'), full: flags.has('full'), odd: flags.has('odd'), live: !flags.has('still'), store: (flags.get('store') as StoreState | null) ?? undefined, language: flags.get('language') ?? '' });
  const failures = new Map<Method, ApiError[]>();
  const answers = new Map<Method, unknown>();
  const held = new Map<Method, { released: Promise<void>; release: () => void }>();
  const delays = new Map<Method, number>();
  const chosen: (string | string[] | null)[] = [];
  let closing: Closing = async () => {};
  const paths = () => [chosen.shift() ?? []].flat();
  const stage: Stage = {
    ...puppets, emit, calls: [], drop: () => {}, active: 0,
    ask: async (method, params) => copy(await (handlers[method] as (p: unknown) => unknown)(copy(params))) as never,
    close: () => new Promise((closed) => {
      const late = setTimeout(() => closed(true), 1500);
      closing(() => clearTimeout(late)).then((answer) => closed(answer !== false), () => closed(true));
    }),
    fail: (method, error, times = 1) => void failures.set(method, Array.from({ length: times }, () => error)),
    answer: (method, result) => void answers.set(method, result),
    hold: (method) => {
      let release = () => {};
      const released = new Promise<void>((done) => (release = done));
      held.set(method, { released, release });
    },
    release: (method) => {
      held.get(method)?.release();
      held.delete(method);
    },
    slow: (method, ms) => void delays.set(method, ms),
    choose: (...answers) => void chosen.push(...answers),
  };
  Object.assign(window, { demo: stage });
  async function run(method: Method, params: unknown): Promise<unknown> {
    const error = failures.get(method)?.shift();
    const wait = delays.get(method);
    if (wait) await pause(wait);
    await held.get(method)?.released;
    if (error) throw error;
    const prepared = answers.get(method);
    answers.delete(method);
    return copy(prepared ?? await (handlers[method] as (p: unknown) => unknown)(params));
  }
  return {
    async call(method, params) {
      const sent = copy(params ?? {});
      stage.calls = [...stage.calls.slice(-199), { method, params: sent }];
      try {
        return await run(method, sent);
      } finally {
        if (slow) await pause(SLOW);
      }
    },
    async listen(h) {
      handler = h;
    },
    shell: {
      pickFiles: async () => paths(),
      pickFolder: async () => paths()[0] ?? null,
      pickSave: async () => paths()[0] ?? null,
      ...(flags.has('shell') ? { onFileDrop: (h: Stage['drop']) => void (stage.drop = h) } : {}),
      onClosing: (h) => void (closing = h),
      setBadge: (n) => (document.title = n > 0 ? `(${n}) Postrider` : 'Postrider'),
      active: () => void stage.active++,
    },
  };
}
