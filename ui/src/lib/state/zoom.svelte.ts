// Everything larger or smaller. A browser does this itself; in a window of our own, the shell does.
import { t } from '$lib/i18n/i18n.svelte';
import { shell } from '$lib/ipc/client';
import { attempt, toasts } from './ui.svelte';

/** In percent. */
export const sizes = [50, 67, 80, 90, 100, 110, 125, 150, 175, 200] as const;
const USUAL = 100;

class Zoom {
  /** In percent. `null` where it is not ours to change. */
  now = $state<number | null>(null);
  #turn: Promise<unknown> = Promise.resolve();
  #note = 0;

  /** Asks how large everything is at the moment. */
  async learn(): Promise<void> {
    this.now = (await shell().zoom?.()) ?? null;
  }
  set(percent: number): void {
    this.now = percent;
    // One after the other, and each time what is wanted by then.
    const done = this.#turn.then(() => shell().zoom?.(this.now ?? USUAL));
    this.#turn = done.catch(() => {});
    attempt(done);
  }
  /** One size up or down. `0`: the usual one. */
  step(by: 1 | -1 | 0): void {
    const now = this.now;
    if (now === null) return;
    const next = by === 0 ? USUAL : by > 0 ? sizes.find((s) => s > now) : sizes.findLast((s) => s < now);
    if (next !== undefined && next !== now) this.set(next);
    this.#note = toasts.replace(this.#note, t('app.everythingIsShownAt', { percent: `${this.now}%` }), { seconds: 3 });
  }
}
export const zoom = new Zoom();
