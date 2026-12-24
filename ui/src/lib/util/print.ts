// Printing a conversation: a clean document in a frame of its own, without the app around it.
import { rpc, RpcError, type Address, type Message, type MessageBody } from '$lib/ipc/client';
import { app } from '$lib/state/app.svelte';
import { toasts } from '$lib/state/ui.svelte';
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { fullDate, sentences } from './format';
import { keepShapes } from './shape';
import { titled } from './subject';
import { called, visible } from './visible';

const esc = (s: string) => visible(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]!);
const person = (a: Address) => `<bdi>${esc(called(a))}</bdi>${called(a) === visible(a.email) ? '' : ` &lt;${esc(a.email)}&gt;`}`;
const people = (list: Address[]) => list.map(person).join(', ');

/** Everything on paper has class names of its own, so that it gives no other look to what stands in a message. */
const style = (): string => `body{margin:0;font:12px/1.5 system-ui,sans-serif;color:#000}
  .pr-title{margin:0 0 12px;font-size:18px;font-weight:600;overflow-wrap:anywhere}
  .pr-message{padding:12px 0;border-top:1px solid #999}
  .pr-from{display:flex;gap:16px;break-after:avoid}.pr-from>:first-child{flex:1;min-width:0;font-weight:700;overflow-wrap:anywhere}
  .pr-small{color:#444;overflow-wrap:anywhere;break-after:avoid}
  .pr-body{display:flow-root;margin:12px 0;overflow-y:clip}
  .pr-body img{max-width:100%}.pr-body pre{white-space:pre-wrap}
  details.pr-quote>*{display:none}details.pr-quote::before{content:${JSON.stringify(t('message.quotedTextIsNotPrinted')).replaceAll('<', '')};color:#444}`;

/** How long pictures may take, in milliseconds. */
const PATIENCE = 15_000;

/** What of a message goes on paper. */
export type Sheet = Pick<Message, 'id' | 'from' | 'also_from' | 'to' | 'cc' | 'attachments'> & { date: number | null };

/**
 * The document that goes to the printer. In the app every message has a frame of its own. Here they share a page, and a message
 * must not get out of its place: `flow-root` keeps its margins inside, and `clip` what sticks out at the top and the bottom.
 * To the sides it may stick out, because the browser makes everything smaller until it fits on the paper.
 * `bodies`: `null` for a text that could not be loaded. Nobody may take what is missing for all there was.
 */
export function paper(subject: string, messages: readonly Sheet[], bodies: readonly (Pick<MessageBody, 'html'> | null)[], pictures: string): string {
  const csp = `default-src 'none'; img-src ${pictures || "'none'"} data:; style-src 'unsafe-inline'`;
  const parts = messages.map((m, i) => {
    const files = m.attachments.filter((a) => !a.inline).map((a) => a.name);
    return `<section class="pr-message"><div class="pr-from"><div>${people([m.from, ...m.also_from])}</div><div>${m.date === null ? '' : esc(fullDate(m.date))}</div></div>
      <div class="pr-small">${esc(t('message.printedTo'))} ${people(m.to) || esc(t('message.undisclosedRecipients'))}${m.cc.length ? `<br>${esc(t('message.printedCc'))} ${people(m.cc)}` : ''}</div><div class="pr-body">${bodies[i]?.html ?? `<div class="pr-small">${esc(t('message.theTextIsMissingOnPaper'))}</div>`}</div>
      ${files.length ? `<div class="pr-small">${esc(t('message.printedFiles', { names: files.join(', ') }))}</div>` : ''}</section>`;
  });
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp.replaceAll('"', '')}"><title>${esc(subject)}</title>
    <style>${style()}</style><h1 class="pr-title">${esc(titled(subject))}</h1>${parts.join('')}`;
}

/** `pictured`: messages whose pictures from the web are on the screen. On paper nobody should have to do without them. */
export async function printMessages(subject: string, messages: readonly Sheet[], pictured: ReadonlySet<number>): Promise<void> {
  const answers = await Promise.allSettled(messages.map((m) => rpc('messages.body', { message_id: m.id, load_images: pictured.has(m.id) })));
  const failed = answers.filter((a) => a.status === 'rejected');
  if (failed[0]) {
    const why = RpcError.from(failed[0].reason);
    if (failed.length === answers.length) throw why;
    // The others are no less worth printing. Whoever sees this before the paper can still call it off.
    toasts.error(new RpcError({ ...why, message: sentences(t('message.theTextOfMessagesWillBeMissing', { count: failed.length }), engine(why.message)) }));
  }
  const bodies = answers.map((a) => (a.status === 'fulfilled' ? a.value : null));
  const frame = document.createElement('iframe');
  frame.setAttribute('sandbox', 'allow-same-origin allow-modals');
  frame.style.cssText = 'position:fixed;width:800px;height:0;left:-900px;border:0;visibility:hidden';
  frame.srcdoc = paper(subject, messages, bodies, app.resourceBase);
  await new Promise<void>((done) => {
    frame.onload = () => done();
    document.body.append(frame);
    // A picture that does not come by then holds up the others no longer.
    setTimeout(done, PATIENCE);
  });
  if (frame.contentDocument) keepShapes(frame.contentDocument);
  frame.contentWindow?.print();
  // The dialog may still be reading the document when print() returns.
  setTimeout(() => frame.remove(), 60_000);
}
