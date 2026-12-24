/** Where a link that someone typed leads: `example.com` → `https://example.com/`, `me@example.com` → `mailto:…`. `null` if mail must not link there. */
export function linkTarget(typed: string): string | null {
  const t = typed.trim();
  if (/^[^\s@/:]+@[^\s@/]+\.[^\s@/]+$/.test(t)) return `mailto:${t}`;
  try {
    // `example.com:8080` is a host with a port, `tel:112` is not.
    const url = new URL(/^[a-z][a-z0-9+-]*:(?!\d+(\/|$))/i.test(t) || /^tel:/i.test(t) ? t : `https://${t}`);
    if (url.protocol === 'mailto:' || url.protocol === 'tel:') return url.pathname === '' ? null : url.href;
    return (url.protocol === 'https:' || url.protocol === 'http:') && url.hostname.includes('.') && !/\s/.test(t) ? url.href : null;
  } catch {
    return null;
  }
}
