// Pictures in the text. A stored draft refers to them as `cid:<content id>`. The window can only show
// them from the address that came with the attachment, so while editing an element carries both.
import type { DraftAttachment } from '$lib/ipc/client';

const IMG = /<img\b(?:[^>"']|"[^"]*"|'[^']*')*>/gi;
/** Stands in for a picture that cannot be shown here: nothing the browser would try to load. */
export const BLANK = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';

const attribute = (tag: string, name: string): string | null => {
  const m = new RegExp(`\\s${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i').exec(tag);
  return m ? (m[1] ?? m[2] ?? m[3] ?? '') : null;
};
const without = (tag: string, name: string) => tag.replace(new RegExp(`\\s${name}\\s*=\\s*(?:"[^"]*"|'[^']*'|[^\\s>]+)`, 'gi'), '');
const add = (tag: string, name: string, value: string) => tag.replace(/^<img/i, `<img ${name}="${value.replace(/&(?!amp;)/g, '&amp;').replace(/"/g, '&quot;')}"`);

/** From the stored form to the one the editor shows. */
export function forEditor(html: string, attachments: readonly DraftAttachment[]): string {
  if (!/<img/i.test(html)) return html;
  const shown = new Map(attachments.flatMap((a) => (a.content_id !== null ? [[a.content_id, a.preview_url] as const] : [])));
  return html.replace(IMG, (tag) => {
    const src = attribute(tag, 'src');
    if (src === null) return attribute(tag, 'data-src') === null ? tag : add(tag, 'src', BLANK);
    const cid = /^cid:(.+)$/i.exec(src)?.[1];
    if (!cid) return tag;
    return add(add(without(without(tag, 'src'), 'data-cid'), 'data-cid', cid), 'src', shown.get(cid) ?? BLANK);
  });
}

/**
 * And back. Whatever was shown, the stored form only names the attachment. `pasted` has the pictures
 * that came with an address of their own and were attached since. One that is still on its way is
 * left out until it has arrived.
 */
export function forStorage(html: string, pasted?: ReadonlyMap<string, string>): string {
  if (!/<img/i.test(html)) return html;
  return html.replace(IMG, (tag) => {
    const cid = attribute(tag, 'data-cid') ?? pasted?.get((attribute(tag, 'src') ?? '').replace(/&amp;/g, '&')) ?? null;
    if (cid !== null) return add(without(without(without(tag, 'src'), 'data-cid'), 'data-pending'), 'src', `cid:${cid}`);
    if (attribute(tag, 'data-pending') !== null) return '';
    return attribute(tag, 'data-src') !== null ? without(tag, 'src') : tag;
  });
}

/** The pictures of the draft that the text still shows. */
export function usedPictures(html: string): Set<string> {
  const out = new Set<string>();
  for (const [tag] of html.matchAll(IMG)) {
    const cid = attribute(tag, 'data-cid') ?? /^cid:(.+)$/i.exec(attribute(tag, 'src') ?? '')?.[1];
    if (cid) out.add(cid.replace(/&amp;/g, '&'));
  }
  return out;
}
