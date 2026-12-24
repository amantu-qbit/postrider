// The original message inside an answer, made ready for the frame that shows it.
import type { BodyLink } from '$lib/ipc/client';

import { DRAFTS } from '$lib/state/links';

/** Whether the original is in a text it was moved into: as a quote, or as lines that begin with `>`. */
export const holdsQuote = (html: string): boolean => /<[a-z]+\s(?:[^>]*\s)?class="[^"]*\bgmail_quote\b/.test(html) || /<div\b[^>]*>(?:\s|&nbsp;)*&gt;/.test(html);

export interface ShownQuote { id: number; html: string; links: BodyLink[]; plain: boolean }

/**
 * Gives links the internal addresses the frame needs (see `links.ts`), and finds out whether the
 * original has a design of its own. The document that is parsed here is never shown.
 */
export function shownQuote(draft_id: number, html: string): ShownQuote {
  const body = new DOMParser().parseFromString(html, 'text/html').body;
  const id = DRAFTS + draft_id;
  const links: BodyLink[] = [];
  for (const a of body.querySelectorAll('a[href], area[href]')) {
    const url = a.getAttribute('href')!;
    if (/^pr-link:/.test(url)) continue;
    links.push({ url, text: (a.textContent || a.getAttribute('alt') || '').trim() });
    a.setAttribute('href', `pr-link:${id}/${links.length - 1}`);
    a.setAttribute('title', url);
  }
  const plain = !body.querySelector('[bgcolor], [background], font[color], table[width], [style*="background"], [style*="color"]');
  return { id, html: body.innerHTML, links, plain };
}
