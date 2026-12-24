// Changing one's mind about the kind of an answer, with the text already begun.
import { rpc, type Address, type Attachment, type ComposeFrom, type Draft, type DraftKind } from '$lib/ipc/client';
import { attributed } from '$lib/util/attribution';
import { addRecipients, sameAddress } from '$lib/util/recipients';
import type { OpenDraft } from './draft.svelte';

export type AnswerKind = Exclude<DraftKind, 'new'>;

const source = (message_id: number, kind: AnswerKind): ComposeFrom =>
  kind === 'forward' ? { type: 'forward', message_id, as_attachment: false } : { type: 'reply', message_id, all: kind === 'reply_all' };
/** A new message. What stands above the original is in the language of the user. */
export async function startDraft(from: ComposeFrom): Promise<Draft> {
  const draft = await rpc('compose.start', { from });
  return draft.quote_html === null ? draft : { ...draft, quote_html: attributed(draft.quote_html) };
}
const minus = (a: readonly Address[], b: readonly Address[]) => a.filter((x) => !b.some((y) => sameAddress(x.email, y.email)));

/**
 * What an answer of another kind has instead of this one. `was` and `next` are how both begin, so
 * that what the user changed can be told from what was there, and stays.
 */
export function become(now: Draft, was: Draft, next: Draft): Partial<Draft> {
  const patch: Partial<Draft> = { kind: next.kind, quote_encrypted: next.quote_encrypted };
  // The recipients of a forwarded message and those of an answer have nothing to do with each other.
  const kept = (field: 'to' | 'cc' | 'bcc') => ((now.kind === 'forward') === (next.kind === 'forward') ? minus(now[field], [...was.to, ...was.cc, ...was.bcc]) : []);
  patch.to = addRecipients(next.to, kept('to'));
  patch.cc = addRecipients(next.cc, minus(kept('cc'), patch.to));
  patch.bcc = addRecipients(next.bcc, kept('bcc'));
  if (now.subject === was.subject) patch.subject = next.subject;
  // Without the original there is nothing to forward. An answer without it was meant that way.
  if (now.quote_html !== null || (next.kind === 'forward' && !now.html.includes('gmail_quote'))) patch.quote_html = next.quote_html;
  return patch;
}

export async function answerAs(entry: OpenDraft, kind: AnswerKind): Promise<void> {
  const { related, kind: before } = entry.draft;
  if (related === null || before === 'new' || before === kind) return;
  const [was, next, body] = await Promise.all([
    startDraft(source(related, before)), startDraft(source(related, kind)),
    kind === 'forward' || before === 'forward' ? rpc('messages.body', { message_id: related, load_images: false }) : null,
  ]);
  // Both were only looked at. Those of a forward hold copies of all its files.
  for (const d of [was, next]) void rpc('drafts.discard', { draft_id: d.id }).catch(() => {});
  const files: Attachment[] = body?.attachments.filter((a) => !a.inline) ?? [];
  entry.change(become(entry.read(), was, next));
  if (kind === 'forward') {
    for (const f of files) entry.files.addPart(f.name, related, f.part);
  } else if (before === 'forward') {
    for (const a of entry.files.listed) if (files.some((f) => f.name === a.name && f.size === a.size)) await entry.files.remove(a);
  }
}
