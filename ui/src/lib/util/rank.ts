// Finding things by a few letters. Whole words win over word starts, those over letters in order.

/** 0 means no match; higher is better. */
export function score(text: string, query: string): number {
  const t = text.toLowerCase();
  const q = query.trim().toLowerCase();
  if (!q) return 1;
  if (t.startsWith(q)) return 1000 - t.length;
  const words = t.split(/[^\p{L}\p{N}]+/u);
  // Every word of the query starts some word of the text.
  if (q.split(/\s+/).every((p) => words.some((w) => w.startsWith(p)))) return 700 - t.length;
  const at = t.indexOf(q);
  if (at >= 0) return 500 - at;
  let i = 0;
  let gaps = 0;
  for (const c of q.replace(/\s+/g, '')) {
    const next = t.indexOf(c, i);
    if (next < 0) return 0;
    gaps += next - i;
    i = next + 1;
  }
  // Letters scattered over a long text mean nothing.
  return gaps <= q.length * 3 ? Math.max(1, 200 - gaps * 5) : 0;
}

export function rank<T>(items: readonly T[], query: string, text: (item: T) => string): T[] {
  if (!query.trim()) return [...items];
  return items.map((item, i) => ({ item, i, s: score(text(item), query) })).filter((x) => x.s > 0).sort((a, b) => b.s - a.s || a.i - b.i).map((x) => x.item);
}
