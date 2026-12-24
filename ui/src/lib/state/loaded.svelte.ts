// What only one page needs from the engine: fetched when the page opens, and again when an event says
// that it has changed.
import { RpcError, type AppEvent } from '$lib/ipc/client';
import { app } from './app.svelte';

export class Loaded<T> {
  /** `null` until the first answer. Set it to show a change before the engine has confirmed it. */
  value = $state.raw<T | null>(null);
  error = $state.raw<RpcError | null>(null);
  #get: () => Promise<T>;
  #asked = 0;

  constructor(get: () => Promise<T>) {
    this.#get = get;
  }
  load = async (): Promise<void> => {
    const mine = ++this.#asked;
    try {
      const value = await this.#get();
      if (mine !== this.#asked) return;
      this.value = value;
      this.error = null;
    } catch (e) {
      if (mine === this.#asked) this.error = RpcError.from(e);
    }
  };
}

/** For the script of a component. */
export function loaded<T>(get: () => Promise<T>, ...events: AppEvent['type'][]): Loaded<T> {
  const it = new Loaded(get);
  $effect(() => {
    void it.load();
    return app.on((e) => { if (events.includes(e.type)) void it.load(); });
  });
  return it;
}
