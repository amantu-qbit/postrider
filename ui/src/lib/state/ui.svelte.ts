// Transient things on top of the page: toasts, dialogs, menus, the selection.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { SvelteMap, SvelteSet } from 'svelte/reactivity';
import type { MenuItem } from '$lib/components/Menu.svelte';
import type { Anchor } from '$lib/components/Popover.svelte';
import { RpcError, type Account, type ApiError, type Mailbox, type MailboxKind, type Target, type Waits } from '$lib/ipc/client';
import { list } from './list.svelte';

export interface Toast {
  id: number;
  text: string;
  action?: { label: string; run: () => void };
  /** What is likely to be wanted next. The action is the way back. */
  also?: Toast['action'];
  error?: boolean;
  /** When the action stops being possible, in milliseconds. The seconds that are left are shown. */
  until?: number;
  /** How far something is that takes a while. `null` or a `total` of 0: nobody knows. */
  progress?: () => { done: number; total: number; waits: Waits | null } | null;
  /** It does not go away by itself. */
  stays?: boolean;
}
type ToastOptions = Pick<Toast, 'action' | 'also' | 'error' | 'until' | 'progress'> & { seconds?: number };

const passing = (t: Toast): boolean => !t.error && !t.progress && t.until === undefined && !t.stays;

class Toasts {
  items = $state.raw<Toast[]>([]);
  /** Whether somebody is reading them, or about to press something there. */
  busy = (): boolean => false;
  /** What they do not cover if there is another place for them, and how much that matters. */
  readonly around = new SvelteMap<Element, number>();
  /** An attachment for the parts of a message that is being written: 1 for what is written, 2 for what can be pressed in between, 3 for what is always there. */
  keepOff(weight: 1 | 2 | 3): (node: Element) => () => void {
    return (node) => {
      this.around.set(node, weight);
      return () => void this.around.delete(node);
    };
  }
  #seq = 0;
  #timers = new Map<number, ReturnType<typeof setTimeout>>();

  /** Shows a message. With `seconds: 0` it stays until dismissed. */
  show(text: string, options: ToastOptions = {}): number {
    const id = ++this.#seq;
    const toast = this.#toast(id, text, options);
    // What was done last makes room for what is done now. Whoever sorts mail quickly would otherwise pile them up.
    // What has to be read, counts down or is still going on stays, but nobody takes in more than three.
    const stay = passing(toast) ? this.items.filter((t) => !passing(t)) : this.items;
    for (const t of this.items) if (!stay.slice(-2).includes(t)) this.dismiss(t.id);
    this.items = [...this.items, toast];
    return id;
  }
  /** Says something new in the same place, or shows it if the old one is gone. */
  replace(id: number, text: string, options: ToastOptions = {}): number {
    if (!this.items.some((t) => t.id === id)) return this.show(text, options);
    clearTimeout(this.#timers.get(id));
    this.items = this.items.map((t) => (t.id === id ? this.#toast(id, text, options) : t));
    return id;
  }
  #toast(id: number, text: string, { action, also, error, until, progress, seconds = error || also ? 10 : 6 }: ToastOptions): Toast {
    if (seconds > 0) this.#limit(id, seconds);
    return { id, text, action, also, error, until, progress, stays: seconds === 0 };
  }
  /** Its time is over at the earliest now. It does not go away under the pointer, or with the keyboard in it. */
  #limit(id: number, seconds: number): void {
    this.#timers.set(id, setTimeout(() => (this.busy() ? this.#limit(id, 1) : this.dismiss(id)), seconds * 1000));
  }
  /** What went wrong, in our words, with more about it behind a button. */
  error(e: unknown): void {
    const error = RpcError.from(e), message = engine(error.message);
    // The same once more is no news, but it has just happened again.
    const same = this.items.find((t) => t.error && t.text === message);
    if (same) this.dismiss(same.id);
    this.show(message, { error: true, action: error.detail ? { label: t('common.details'), run: () => void dialogs.details(error) } : undefined });
  }
  dismiss(id: number): void {
    clearTimeout(this.#timers.get(id));
    this.#timers.delete(id);
    this.items = this.items.filter((t) => t.id !== id);
  }
  clear(): void {
    for (const t of this.items) this.dismiss(t.id);
  }
}
export const toasts = new Toasts();
/** For work on many conversations that stopped somewhere in the middle. What was done is said by others. */
export function halfway(error: ApiError | null): void {
  if (error) toasts.error({ ...error, message: t('app.notAllOfThemWereChanged', { message: engine(error.message) }) });
}
/** Says what is going on if it takes so long that somebody could think that nothing has happened. */
export async function patiently<T>(text: string, work: Promise<T>): Promise<T> {
  let note = 0;
  const timer = setTimeout(() => (note = toasts.show(text, { seconds: 0 })), 700);
  try {
    return await work;
  } finally {
    clearTimeout(timer);
    if (note) toasts.dismiss(note);
  }
}
/** Run something nobody waits for. If it fails, say so. */
export const attempt = (work: Promise<unknown>): void => void work.catch((e) => toasts.error(e));

export interface Question {
  title: string;
  text?: string;
  confirm: string;
  /** `null` where there is nothing to decide. */
  cancel?: string | null;
  danger?: boolean;
  /** Ask for a line of text. */
  input?: { label: string; value?: string; placeholder?: string };
}

class Dialogs {
  current = $state.raw<(Question & { resolve: (v: string | null) => void }) | null>(null);

  /** Resolves with the text entered (empty string if none was asked for), or `null` if cancelled. */
  ask(q: Question): Promise<string | null> {
    this.current?.resolve(null);
    return new Promise((resolve) => {
      this.current = { ...q, resolve: (v) => { this.current = null; resolve(v); } };
    });
  }
  async confirm(q: Question): Promise<boolean> {
    return (await this.ask(q)) !== null;
  }
  async tell(title: string, text: string): Promise<void> {
    await this.ask({ title, text, confirm: t('common.close'), cancel: null });
  }
  /** What is behind an error: the words of a server, or what was found on this computer. */
  async details({ kind, detail }: Partial<Pick<ApiError, 'kind' | 'detail'>>): Promise<void> {
    if (detail) await this.tell(kind === 'crypto' || kind === 'storage' || kind === 'internal' ? t('common.details') : t('app.theServerSaid'), detail);
  }
}
export const dialogs = new Dialogs();

class Selection {
  /** Rows, by what the list knows them by. */
  readonly ids = new SvelteSet<number>();
  /** Everything in the view, including conversations that are not loaded. What comes in later is not meant. */
  everything = $state.raw<Target | null>(null);
  #anchor: number | null = null;
  /** Goes up when something else is chosen, which ends a `span` that is still being loaded. */
  #turn = 0;

  constructor() {
    list.onleave = (keys) => { for (const key of keys) this.ids.delete(key); };
  }

  get all(): boolean {
    return this.everything !== null;
  }
  get any(): boolean {
    return this.all || this.ids.size > 0;
  }
  has(key: number): boolean {
    return this.all || this.ids.has(key);
  }
  toggle(key: number, on?: boolean): void {
    this.#turn++;
    this.everything = null;
    if (on ?? !this.ids.has(key)) this.ids.add(key);
    else this.ids.delete(key);
  }
  set(keys: Iterable<number>): void {
    this.clear();
    for (const key of keys) this.ids.add(key);
  }
  clear(): void {
    this.#turn++;
    this.everything = null;
    this.ids.clear();
    this.#anchor = null;
  }

  /** Position of the row that was chosen last, wherever it has moved to: where a range starts. */
  get anchor(): number {
    return this.#anchor === null ? -1 : list.at(this.#anchor);
  }
  set anchor(index: number) {
    const row = list.row(index);
    this.#anchor = row ? list.key(row) : null;
  }
  /** Everything from the row that was chosen last to this one. What is not loaded follows when it is. */
  async span(to: number, on: boolean): Promise<void> {
    const from = this.anchor;
    this.everything = null;
    const turn = ++this.#turn;
    for await (const rows of list.between(Math.min(from, to), Math.max(from, to))) {
      if (turn !== this.#turn) return;
      for (const r of rows) if (on) this.ids.add(list.key(r)); else this.ids.delete(list.key(r));
    }
  }
}
export const selection = new Selection();

export interface OpenMenu { anchor: Anchor; items: MenuItem[]; label: string; align?: 'start' | 'end' }
export type Picker = { anchor: Anchor } & (
  | { kind: 'snooze' | 'move' | 'label'; target: Target }
  | { kind: 'color'; value: string | null; onpick: (color: string | null) => void }
);

/** Menus and pickers can be opened from buttons, rows and keys alike, so there is one of each. */
/** `box`: the one to change. Without it, a new one is made inside of `under`, maybe with this name. */
export interface BoxRequest { account: Account; kind: MailboxKind; box?: Mailbox; under?: Mailbox; name?: string; ondone: (box: Mailbox | null) => void }

class Floating {
  menu = $state.raw<OpenMenu | null>(null);
  picker = $state.raw<Picker | null>(null);
  /** A label or folder that is being made or changed. */
  box = $state.raw<BoxRequest | null>(null);
  /** Full-screen helpers. */
  overlay = $state<'palette' | 'shortcuts' | null>(null);

  openMenu(anchor: Anchor, label: string, items: MenuItem[], align?: 'start' | 'end'): void {
    this.picker = null;
    // Opening the menu that is already open closes it, as a button should.
    this.menu = this.menu && this.menu.anchor === anchor ? null : { anchor, label, items, align };
  }
  openPicker(picker: Picker): void {
    this.menu = null;
    this.picker = this.picker && this.picker.anchor === picker.anchor && this.picker.kind === picker.kind ? null : picker;
  }
}
export const floating = new Floating();
