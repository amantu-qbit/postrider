// The key for undo. It goes back step by step, as it does in every editor, and always begins with what was done last.
// That counts from the moment the user does it and not from the answer of the engine: a key pressed in between, once
// or more often, must not take back what was done before.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError } from '$lib/ipc/client';
import { cursor } from './cursor.svelte';
import { list } from './list.svelte';
import { attempt, toasts, type Toast } from './ui.svelte';

/** What the key can be about, in the order in which it was begun. */
let begun: Undoable[] = [];
/** Nobody remembers more than that, and going back blindly is no help. */
const STEPS = 20;
let count = 0;
/** What the last note was about. */
let told = 0;
/**
 * Says what has come of something, unless there is word of something newer already. Answers need not come in the order
 * of the questions, and what was done last is what somebody wants to read about, and take back.
 */
function say(about: number, text: string, options?: Parameters<typeof toasts.show>[1]): number {
  if (about < told) return 0;
  told = about;
  return toasts.show(text, options);
}

/** Something the user does, from before the first call until it cannot be taken back any more. */
export class Undoable {
  /** The key was pressed before this was done. It is taken back as soon as it is. */
  calledOff = false;
  /** `undefined` as long as it is not done, `null` if nothing takes it back. */
  #back: (() => void) | null | undefined;
  readonly #stop: () => void;
  readonly #number = ++count;
  /** Puts the keyboard back on the row it was on when this began. */
  readonly #place = cursor.mark();
  #late: ReturnType<typeof setTimeout> | undefined;
  #note = 0;

  constructor(stop: () => void) {
    this.#stop = stop;
  }

  /** The key means this. Whoever presses it again, because nothing seems to happen, still means the same. */
  undo(): void {
    if (this.#back) return this.#back();
    if (this.calledOff) return;
    this.calledOff = true;
    // Usually it is done before anybody could read this.
    this.#late = setTimeout(() => (this.#note = toasts.show(t('app.willBeUndoneAsSoonAs'), { seconds: 0 })), 1000);
    this.#stop();
  }
  /** It is to stay after all, because the user has done the same once more. */
  keep(): void {
    this.calledOff = false;
    clearTimeout(this.#late);
    toasts.dismiss(this.#note);
  }

  /** It is done, and this is how it is taken back. `text` says what it was, if nothing has said that yet. */
  done(back: (() => void) | null, text: string | null = null): void {
    const { calledOff } = this;
    this.keep();
    this.#back = back;
    // What nothing takes back is the end of the way: behind it, things are not as they were.
    if (!back && begun.includes(this)) begun = begun.slice(begun.indexOf(this) + 1);
    if (!calledOff) return;
    if (back) back();
    else toasts.show(text ? t('app.whatThatCannotBeUndone', { what: text }) : t('app.nothingToUndo'));
  }
  /** It is over. If it is not done by now, it has failed or changed nothing, and the key is about what was done before again. */
  end(): void {
    // Unless it was pressed for this one. Whoever presses it once more does not mean the one before either.
    if (this.#back === undefined && this.calledOff) begun = begun.slice(begun.indexOf(this) + 1);
    else if (this.#back === undefined) this.forget();
    this.keep();
  }
  /** It is taken back, or cannot be any more. What was done after it is not touched by that. */
  forget(): void {
    begun = begun.filter((u) => u !== this);
  }
  /** It could not be taken back. What was done since comes first all the same. */
  #remember(): void {
    begun = [...begun.filter((u) => u !== this), this].sort((a, b) => a.#number - b.#number);
  }

  /** Says what was done and offers to undo it, with tokens of the engine. No text: no toast. `undone` is what is said afterwards, or how. `also`: what else is offered. */
  report(text: string | null, tokens: readonly (number | null)[], undone: string | (() => void) = text ? t('app.undoneWhat', { what: text }) : t('app.undone'), also?: Toast['also']): void {
    const known = tokens.filter((t) => t !== null);
    let toast = 0;
    const back = known.length === 0 ? null : () => {
      const now = ++count;
      this.forget();
      toasts.dismiss(toast);
      this.#place();
      attempt(Promise.all(known.map((action_id) => rpc('actions.undo', { action_id }))).then(() => {
        // What comes back can be off the screen, or in another view.
        if (typeof undone === 'string') say(now, undone);
        else undone();
        return list.refresh();
        // The list may have changed before it was there again.
      }).then(this.#place).finally(() => cursor.settle()));
    };
    // What is taken back in a moment is not offered any more.
    if (text && !this.calledOff) toast = say(this.#number, text, { also, ...(back ? { action: { label: t('common.undo'), run: back } } : {}) });
    this.done(back, text);
  }
  /** The same for what is taken back by another call. What comes back may be off the screen by then, so that is said as well. */
  offer(text: string, back: () => Promise<unknown>, undone: string): void {
    let toast = 0;
    const take = () => {
      const now = ++count;
      this.forget();
      toasts.dismiss(toast);
      back().then(() => say(now, undone), (e) => {
        // Nobody else has it any more, so this one waits until it worked or is not wanted.
        toast = toasts.show(t('app.thatCouldNotBeUndoneMessage', { message: engine(RpcError.from(e).message) }), { seconds: 0, error: true, action: { label: t('common.tryAgain'), run: take } });
        this.#remember();
      });
    };
    if (!this.calledOff) toast = say(this.#number, text, { seconds: 10, action: { label: t('common.undo'), run: take } });
    this.done(take);
  }
}

/**
 * To be called with the first call for something that can be undone, and followed by `end()` whatever comes of it.
 * `stop`: what can be done about it before it is done.
 */
export function begin(stop: () => void = () => {}): Undoable {
  const doing = new Undoable(stop);
  begun = [...begun, doing].slice(-STEPS);
  return doing;
}
/** For something that no key brings back. It must not bring back what was done before it instead. */
export const beyondUndo = (): void => begin().done(null);

/** Work that is under way: what it does, and what takes it back. If it fails, that is up to the caller. */
export async function offerUndo(work: Promise<unknown>, text: string, back: () => Promise<unknown>, undone: string): Promise<void> {
  const doing = begin();
  try {
    await work;
    doing.offer(text, back, undone);
  } finally {
    doing.end();
  }
}

export function undoLast(): void {
  const last = begun.at(-1);
  if (last) last.undo();
  else toasts.show(t('app.nothingToUndo'));
}
/** The store is locked, and with it everything that was done. */
export function forgetAll(): void {
  for (const u of begun) u.keep();
  begun = [];
}
