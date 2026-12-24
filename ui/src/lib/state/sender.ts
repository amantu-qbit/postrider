// Who a message comes from. Choosing somebody else also changes the signature, the account the draft
// lies in, and what can be encrypted.
import { t } from '$lib/i18n/i18n.svelte';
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
    const replace = await dialogs.confirm({ title: t('compose.replaceYourSignature'), text: t('compose.youHaveChangedTheSignatureIn', { email: next.email }), confirm: t('common.replace'), cancel: t('compose.keep') });
    if (replace) entry.sign(was, next.signature_html, true);
  }
  entry.change({ account_id: next.account_id, identity_id: next.id });
}
