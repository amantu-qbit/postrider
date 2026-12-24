// Links in mail. The frame that shows a message only knows internal addresses, `pr-link:<message>/<n>`:
// WebKit connects to the host of a real one as soon as it is clicked, before anyone can object.
import { engine } from '$lib/i18n/engine';
import { t } from '$lib/i18n/i18n.svelte';
import { rpc, RpcError, type BodyLink } from '$lib/ipc/client';
import { composeRequests } from './app.svelte';
import { attached } from './attached.svelte';
import { dialogs, toasts } from './ui.svelte';

/** Numbers for links in drafts. Messages have small ones, so the two never meet. */
export const DRAFTS = 9e12;

const known = new Map<number, readonly BodyLink[]>();

/** Makes the links of a message available. Returns the function that forgets them. */
export function registerLinks(message_id: number, links: readonly BodyLink[]): () => void {
  known.set(message_id, links);
  return () => { if (known.get(message_id) === links) known.delete(message_id); };
}

const INTERNAL = /^pr-link:(\d+)\/(\d+)$/;
const messageOf = (href: string) => Number(INTERNAL.exec(href)?.[1]);

export function resolveLink(href: string): BodyLink | null {
  const m = INTERNAL.exec(href);
  return m ? (known.get(Number(m[1]))?.[Number(m[2])] ?? null) : null;
}

/** Follow a link the user clicked in a message, or show where it really leads. */
export async function followLink(href: string): Promise<void> {
  const link = resolveLink(href);
  if (link) await openLink(link.url, link.text, messageOf(href));
}

/** `message_id`: the message with the link, if it is from one. */
export async function openLink(url: string, text: string | null = null, message_id: number | null = null): Promise<void> {
  if (/^mailto:/i.test(url)) {
    // Nothing outside of these can be used while they are open.
    attached.clear();
    return composeRequests.open({ type: 'mailto', url });
  }
  try {
    // The original inside an answer is not looked at by the engine again: what stands there need not be all of the link,
    // or may have been hidden. So whoever wants to go there sees where that is.
    if (message_id !== null && message_id >= DRAFTS) {
      const shown = url.length > 400 ? `${url.slice(0, 400)}…` : url;
      if (await dialogs.confirm({ title: t('message.openThisLink'), text: t('message.itLeadsToShown', { shown }), confirm: t('common.open'), cancel: t('message.stayHere') })) await rpc('app.open_url', { url, text, message_id: null, confirmed: true });
      return;
    }
    const r = await rpc('app.open_url', { url, text, message_id, confirmed: false });
    if (r.opened) return;
    const go = await dialogs.confirm({
      title: t('message.thisLinkMayNotLeadWhere'), text: r.warning ? engine(r.warning) : t('message.itLeadsToHost', { host: r.host }), confirm: t('message.openHost', { host: r.host }), cancel: t('message.stayHere'), danger: true,
    });
    if (go) await rpc('app.open_url', { url, text, message_id, confirmed: true });
  } catch (e) {
    toasts.error(RpcError.from(e));
  }
}
