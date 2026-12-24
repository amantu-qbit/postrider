// The open conversation, as far as other parts of the UI need to know about it.
import type { ThreadDetail } from '$lib/ipc/client';
import { router } from './router.svelte';

/** What the keyboard and the toolbar can ask of the open conversation. */
export interface ConversationHandle {
  reply(all: boolean): void;
  forward(): void;
  /** Move to the next or previous message in it. */
  step(by: 1 | -1): void;
  expand(all: boolean): void;
  /** Show what has arrived since it was opened, if anything of it is out of sight. */
  news(): void;
  /** Open the conversation after it in the list, or the one before it. */
  go(by: 1 | -1): void;
}

class Conversation {
  detail = $state.raw<ThreadDetail | null>(null);
  /** The list stays next to it. Wished for in the settings, but it needs room. */
  beside = $state(false);
  handle: ConversationHandle | null = null;
  /** What has arrived in it and was not on the screen yet. Whoever puts the conversation away does not mean that. */
  unseen: ReadonlyMap<number, unknown> = new Map();
  #asked: { route: unknown; what: (handle: ConversationHandle) => void } | null = null;

  /** Whoever opens a conversation and answers it at once can be faster than the program. It happens as soon as the conversation is there. */
  ask(what: (handle: ConversationHandle) => void): void {
    if (router.thread === null) return;
    if (this.handle && this.detail?.id === router.thread) what(this.handle);
    else this.#asked = { route: router.route, what };
  }
  /** Something waits for the open conversation. What is typed now is meant for that. */
  get asked(): boolean {
    return this.#asked !== null && this.#asked.route === router.route;
  }
  /** It is on the screen, or cannot be shown. */
  arrived(): void {
    const { asked, handle } = this;
    const what = this.#asked?.what;
    this.#asked = null;
    if (asked && handle && this.detail?.id === router.thread) what?.(handle);
  }
}
export const conversation = new Conversation();
