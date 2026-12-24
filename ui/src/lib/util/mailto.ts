/** What a `mailto:` address asks to be sent (RFC 6068). For showing it, not for sending. */
export function readMailto(url: string): { to: string; subject: string; body: string } {
  const [, path = '', query = ''] = /^mailto:([^?]*)\??(.*)$/is.exec(url) ?? [];
  // `+` is a plus sign here, not a space, so URLSearchParams would read it wrongly.
  const text = (s: string) => { try { return decodeURIComponent(s); } catch { return s; } };
  const fields = new Map(query.split('&').map((f) => { const i = f.indexOf('='); return [text(f.slice(0, i)).toLowerCase(), text(f.slice(i + 1))] as const; }));
  return { to: [text(path), fields.get('to')].filter(Boolean).join(', '), subject: fields.get('subject') ?? '', body: fields.get('body') ?? '' };
}
