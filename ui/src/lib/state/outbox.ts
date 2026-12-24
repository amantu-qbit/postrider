// Mail on its way out: stop it, hurry it up, or put it to rest. Taking it back is in `sending.ts`.
import type { IconName } from '$lib/components/icons.gen';
import { rpc, type Message, type OutboxItem } from '$lib/ipc/client';
import { sentence } from '$lib/util/signin';
import { needsUser, passing, reachable } from '$lib/util/syncline';
import { each } from './actions.svelte';
import { app } from './app.svelte';
import { dialogs, toasts } from './ui.svelte';

/** Still on its way out, or stuck there. Once it has been sent, a message is one like any other, also while its copy is not in Sent yet. */
export const leaving = (m: Message): boolean => m.outbox !== null && m.outbox.state !== 'sent';
/** It lies in a mailbox. Before that nothing can be filed. */
export const filed = (m: Message): boolean => m.outbox === null || m.mailbox_ids.length > 0;

/** Stop messages without opening them. They are in Drafts then. */
export async function cancel(ids: number[]): Promise<void> {
  const stopped = ids.length - await each(ids, async (outbox_id) => void await rpc('outbox.cancel', { outbox_id }));
  if (stopped > 0) toasts.show(stopped === 1 ? 'Not sent. The message is in Drafts' : `Not sent. ${stopped} messages are in Drafts`);
}
const send = async (ids: number[]): Promise<void> => void await each(ids, async (outbox_id) => void await rpc('outbox.send_now', { outbox_id }));
/** The user has seen it, or knows that it arrived. */
const settle = async (ids: number[]): Promise<void> => void await each(ids, async (outbox_id) => void await rpc('outbox.settle', { outbox_id }));

/** Something that can be done about one message, or about several at once. */
export interface Choice { label: string; icon: IconName; run: (ids: number[]) => Promise<void> }
/** Nobody has it yet: only then a message can be stopped, or taken back. */
export const stop: Choice = { label: 'Do not send', icon: 'undo', run: cancel };
const now: Choice = { label: 'Send now', icon: 'sent', run: send };
const retry: Choice = { label: 'Try now', icon: 'sent', run: send };
const rest: Choice = { label: 'Try them again', icon: 'sent', run: send };
const dismiss: Choice = { label: 'Dismiss', icon: 'check', run: settle };
const arrived: Choice = { label: 'It did arrive', icon: 'check', run: settle };
const again: Choice = {
  label: 'Send again', icon: 'sent',
  run: async (ids) => { if (await dialogs.confirm({ title: ids.length === 1 ? 'Send it again?' : 'Send them again?', text: 'If the first attempt did arrive, the recipients get the message twice.', confirm: 'Send again' })) await send(ids); },
};

/** What can be done about a message, which depends on how far it has come. */
export function choices(o: OutboxItem): Choice[] {
  switch (o.state) {
    case 'scheduled': return [now, stop];
    case 'waiting': case 'failed': return [retry, stop];
    case 'uncertain': return [arrived, again];
    case 'sent': return o.rejected.length > 0 ? [rest, dismiss] : [];
    default: return [];
  }
}
/** What can be done about all of these alike. */
export function shared(ids: number[], outbox: readonly OutboxItem[]): Choice[] {
  const [first, ...others] = ids.map((id) => outbox.find((o) => o.id === id)).map((o) => (o ? choices(o) : []));
  return (first ?? []).filter((c) => others.every((x) => x.includes(c)));
}

/** The whole account is out of reach. Why that is, and since when, stands below the mailboxes, and is not about this message. */
export const offline = (o: OutboxItem): boolean => (o.error === null || passing(o.error)) && !reachable(app.sync.get(o.account_id));

/** The server for sending refuses the account. Nobody else asks that server anything, so only its messages know. */
export const refused = (o: OutboxItem): boolean => o.state === 'waiting' && o.error !== null && needsUser(o.error);

/** Why a message is not where it should be, in one or two sentences. `null` while all is well. */
export function trouble(o: OutboxItem): { title: string; text: string; tone: 'warn' | 'danger' } | null {
  const why = sentence(o.error?.message ?? '');
  switch (o.state) {
    case 'waiting': return { tone: 'warn', title: 'Not sent yet', text: offline(o) ? 'It goes out as soon as there is a connection.' : `${why} ${refused(o) ? 'It goes out as soon as that is put right.' : 'Postrider tries again by itself.'}`.trim() };
    case 'failed': return { tone: 'danger', title: 'Not sent', text: why };
    case 'uncertain': return { tone: 'warn', title: 'Perhaps not sent', text: 'The connection broke before the server confirmed the message. Look in Sent on another device, or ask the recipient, before you send it again.' };
    case 'sent': {
      if (o.rejected.length === 0) return null;
      const one = o.rejected.length === 1 ? o.rejected[0]! : null;
      const why = one ? `The server said “${one.message}”.` : 'The server does not know these addresses or refuses mail for them.';
      return { tone: 'danger', title: `Not delivered to ${o.rejected.map((r) => r.email).join(', ')}`, text: `${why} Everybody else has it.` };
    }
    default: return null;
  }
}
