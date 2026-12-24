// How this window is arranged. The engine does not need to know, so it stays in the webview.
// Only ids and sizes belong here: nothing in this file is encrypted.
import type { Mode } from '$lib/util/calendar';

interface Stored {
  /** The sidebar shows icons only. */
  narrow: boolean;
  /** Less important mailboxes are shown. */
  more: boolean;
  /** Folded sections of the sidebar: `account:1`, `box:42`. */
  folded: string[];
  /** Size of the list next to the reading pane, in percent. */
  split: number;
  /** The composer shows the line with the formatting. */
  formats: boolean;
  /** How the calendar is looked at. */
  calendar: Mode;
}

const KEY = 'postrider.window';
const initial: Stored = { narrow: false, more: false, folded: [], split: 42, formats: true, calendar: 'week' };

function read(): Stored {
  try {
    return { ...initial, ...(JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<Stored>) };
  } catch {
    return initial;
  }
}

class Prefs {
  #value = $state.raw(read());
  get value(): Stored {
    return this.#value;
  }
  set(change: Partial<Stored>): void {
    this.#value = { ...this.#value, ...change };
    try {
      localStorage.setItem(KEY, JSON.stringify(this.#value));
    } catch { /* not worth interrupting anyone for */ }
  }
  /** Back to the beginning, when everything on this device is erased. */
  clear(): void {
    this.#value = initial;
    try {
      localStorage.removeItem(KEY);
    } catch { /* as above */ }
  }
  isFolded(key: string): boolean {
    return this.#value.folded.includes(key);
  }
  fold(key: string, on = !this.isFolded(key)): void {
    const rest = this.#value.folded.filter((k) => k !== key);
    this.set({ folded: on ? [...rest, key] : rest });
  }
}
export const prefs = new Prefs();
