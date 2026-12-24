// Addresses for links, the way people type them.
import { isAddress } from './recipients';

/** The complete address, or `null` if it cannot be one. Only kinds that a mail program may open. */
export function completeUrl(typed: string): string | null {
  const s = typed.trim();
  if (s === '' || /\s/.test(s.replace(/^mailto:.*/i, ''))) return null;
  if (/^https?:/i.test(s)) return web(s);
  if (/^(?:mailto:[^\s?]|tel:\+?[\d(])/i.test(s)) return escaped(s);
  // Perhaps with a subject behind it.
  if (isAddress(s.split('?')[0]!)) return `mailto:${escaped(s)}`;
  // `localhost:8080` and `example.org:443/x` have a port, not a scheme.
  if (/^[a-z][a-z\d+.-]*:(?!\d)/i.test(s)) return null;
  const host = /^(?:[^\s/@]+@)?([^\s/:?#]+)(?::\d+)?(?:[/?#]|$)/.exec(s)?.[1] ?? '';
  return /^[\p{L}\p{M}\p{N}-]+(?:\.[\p{L}\p{M}\p{N}-]+)+$/u.test(host) || host === 'localhost' ? web(`https://${s}`) : null;
}
/** The browser knows best how a name is written for the net. It only adds a slash nobody has asked for. */
function web(s: string): string | null {
  if (!/^https?:\/\/[^/]/i.test(s)) return null;
  try {
    const url = new URL(s);
    if (!/[\p{L}\p{N}]/u.test(url.hostname)) return null;
    return url.pathname === '/' && url.search === '' && url.hash === '' && !s.endsWith('/') ? url.href.slice(0, -1) : url.href;
  } catch {
    return null;
  }
}
/** Signs that have no place in an address. What is escaped already stays as it is. */
function escaped(s: string): string {
  return s.replace(/%(?![\da-f]{2})|[^\x21-\x7e]|["<>\\^`{|}]/giu, (c) => {
    try { return encodeURIComponent(c); } catch { return ''; }
  });
}
/** Without what everybody knows, for showing it. */
export const shortUrl = (typed: string): string => typed.trim().replace(/^(?:mailto:|https?:\/\/)/i, '');
