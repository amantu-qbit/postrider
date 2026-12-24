// Contacts, fetched in pages where the user is looking, so that ten thousand of them open as fast as ten.
import { rpc, RpcError, type Contact, type ContactKind } from '$lib/ipc/client';

export const PAGE = 200;

export interface Wanted { text: string; kind: ContactKind }

export class ContactList {
  /** A place for everybody who matches, filled as far as they have been looked at. `null`: nothing is known yet. */
  rows = $state.raw<readonly (Contact | undefined)[] | null>(null);
  error = $state.raw<RpcError | null>(null);

  #wanted: Wanted = { text: '', kind: 'all' };
  #range = { first: 0, last: 0 };
  /** Goes up with every other question, and whenever somebody changed. What was asked before describes how it was. */
  #turn = 0;
  /** The turn that `rows` are from. */
  #shown = -1;
  #asked = new Set<number>();

  /** Those who match something else. The present ones stay until the first of them are here. */
  want(wanted: Wanted): Promise<void> {
    this.#wanted = wanted;
    this.#range = { first: 0, last: 0 };
    return this.again();
  }
  /** Somebody has changed, or it did not work the last time. */
  again(): Promise<void> {
    this.#turn++;
    this.#asked.clear();
    return this.#fetch();
  }
  /** These can be seen. */
  look(first: number, last: number): Promise<void> {
    this.#range = { first, last };
    // Until there is an answer, nobody knows how many there are.
    return this.#shown === this.#turn ? this.#fetch() : Promise.resolve();
  }
  /** Out of the list at once. The engine says later that somebody has changed. */
  drop(id: number): void {
    const at = this.at(id);
    if (this.rows && at >= 0) this.rows = this.rows.toSpliced(at, 1);
  }
  /** Where somebody is, or -1 if that is not known. */
  at(id: number): number {
    return this.rows?.findIndex((c) => c?.id === id) ?? -1;
  }

  async #fetch(): Promise<void> {
    const turn = this.#turn;
    const has = (page: number) => this.#asked.has(page) || (this.#shown === turn && page * PAGE >= (this.rows?.length ?? 0));
    const pages: number[] = [];
    for (let p = Math.floor(this.#range.first / PAGE); p <= Math.floor(this.#range.last / PAGE); p++) if (!has(p)) pages.push(p);
    if (!pages.length) return;
    for (const p of pages) this.#asked.add(p);
    try {
      const found = await Promise.all(pages.map((p) => rpc('contacts.list', { ...this.#wanted, offset: p * PAGE, limit: PAGE })));
      if (turn !== this.#turn) return;
      const rows = this.#shown === turn ? [...(this.rows ?? [])] : [];
      rows.length = Math.max(...found.map((f) => f.total));
      found.forEach(({ items }, i) => items.forEach((c, n) => (rows[pages[i]! * PAGE + n] = c)));
      [this.rows, this.#shown, this.error] = [rows, turn, null];
    } catch (e) {
      if (turn !== this.#turn) return;
      for (const p of pages) this.#asked.delete(p);
      this.error = RpcError.from(e);
    }
  }
}
