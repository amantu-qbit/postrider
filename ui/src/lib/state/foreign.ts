// Drafts that another device left on the server. Until somebody goes on with one of them here, they are
// messages to the engine: their rows in Drafts have no `draft_id`, and there is nothing to discard.
import { rpc, type ActionRes, type Message } from '$lib/ipc/client';
import { app } from './app.svelte';

const inDrafts = (m: Message): boolean => m.outbox === null && m.mailbox_ids.some((id) => app.mailboxById.get(id)?.role === 'drafts');

/** The messages of these conversations that are drafts of another device, oldest first. */
export async function foreignDrafts(threads: readonly number[]): Promise<number[]> {
  const found = await Promise.all(threads.map((thread_id) => rpc('threads.get', { thread_id })));
  return found.flatMap((t) => t.messages.filter(inDrafts).map((m) => m.id));
}
/** Moves them to the trash, on the server as well. */
export async function trashForeign(threads: readonly number[]): Promise<ActionRes> {
  const ids = await foreignDrafts(threads);
  // Somebody was faster.
  if (ids.length === 0) return { undo: null, count: 0, error: null };
  return rpc('actions.apply', { target: { type: 'messages', ids }, action: { type: 'trash' } });
}
