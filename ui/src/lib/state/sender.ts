// Who a message comes from. Choosing somebody else also changes the signature, the account the draft
// lies in, and what can be encrypted.
import type { Identity } from '$lib/ipc/client';
import { app } from './app.svelte';
import type { OpenDraft } from './draft.svelte';
import { dialogs } from './ui.svelte';

export interface Sender { identity: Identity; account: string }
/** Every address mail can be sent from, over all accounts in use. */
export const senders = (): Sender[] => app.active.flatMap((a) => a.identities.map((identity) => ({ identity, account: a.name })));

export async function changeSender(entry: OpenDraft, next: Identity): Promise<void> {
  const old = entry.identity;
  if (old?.id === next.id) return;
  const was = old?.signature_html ?? '';
  if (!entry.sign(was, next.signature_html)) {
    const replace = await dialogs.confirm({ title: 'Replace your signature?', text: `You have changed the signature in this message. It can stay, or give way to the one of ${next.email}.`, confirm: 'Replace', cancel: 'Keep' });
    if (replace) entry.sign(was, next.signature_html, true);
  }
  entry.change({ account_id: next.account_id, identity_id: next.id });
}
