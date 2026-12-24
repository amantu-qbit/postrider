// The row of the list the keyboard is on.
import { list, type ThreadList } from './list.svelte';

export class Cursor {
  #row = $state.raw<{ key: number; id: number } | null>(null);
  /** Where it was last seen, for when its row leaves the list, or where it goes. */
  #index = -1;
  /** The row it goes to has to be loaded first. Until then it is on none. */
  #waiting = false;
  /** Goes up whenever somebody puts it somewhere, and not when it only follows the list. */
  #placed = 0;
  #list: ThreadList;
  /** Set by the list: scroll a row into view. */
  reveal: (index: number) => void = () => {};

  constructor(of: ThreadList) {
    this.#list = of;
  }

  /** What the list knows its row by. */
  get key(): number | null {
    return this.#row?.key ?? null;
  }
  /** Position of its row, or -1. */
  get index(): number {
    return this.#row === null ? -1 : this.#list.at(this.#row.key);
  }
  /** Its conversation. */
  get id(): number | null {
    return this.#row?.id ?? null;
  }
  /** Go to a conversation, which may not be in the list. If it has several rows, one that is marked stays so. */
  set id(id: number | null) {
    if (id === this.id) return;
    this.clear();
    if (id === null) return;
    const index = this.#list.indexOf(id);
    if (index < 0) this.#row = { key: id, id };
    else this.set(index);
  }

  /** Go to a row, also if it has to be loaded first. */
  set(index: number): void {
    this.take(index);
    if (this.#index >= 0) this.reveal(this.#index);
  }
  /** The same without scrolling, for a row under the pointer. */
  take(index: number): void {
    this.#placed++;
    this.#index = Math.max(0, index);
    this.#waiting = true;
    this.#row = null;
    this.settle();
  }
  move(by: number): void {
    // The first key press marks a row instead of skipping it: one that can be seen.
    this.set(this.#row || this.#waiting ? this.#index + by : Math.max(this.#index, this.#list.first));
  }
  /**
   * Remembers its row, for what takes that out of the list and may be taken back. The answer brings it back there,
   * unless somebody has put it elsewhere since: the next key is about what has just come back, and not about its neighbour.
   */
  mark(): () => void {
    const row = this.#row, placed = this.#placed;
    return () => {
      if (row && placed === this.#placed) this.#row = row;
    };
  }
  /** After the list changed: stay with the conversation, or take the one that moved into its place. */
  settle(): void {
    const at = this.index;
    if (at >= 0) this.#index = at;
    else if (this.#index < 0) this.#row = null;
    else if (this.#list.loaded) {
      this.#index = Math.min(this.#index, this.#list.total - 1);
      const row = this.#list.row(this.#index);
      this.#row = row ? { key: this.#list.key(row), id: row.id } : null;
      this.#waiting = !row && this.#index >= 0;
    }
    this.#list.pin = this.#index;
  }
  clear(): void {
    this.#placed++;
    this.#row = null;
    this.#index = this.#list.pin = -1;
    this.#waiting = false;
  }
}
export const cursor = new Cursor(list);
