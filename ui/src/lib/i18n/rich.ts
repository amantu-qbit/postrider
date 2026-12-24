// `You sign in as <b>{email}</b>.` in parts.
export type Part = { tag: null; text: string } | { tag: string; text: string };

const kept = new Map<string, Part[]>();
/** Tags are names and stand for what the page puts there. They are not inside of each other. */
export function split(text: string): Part[] {
  let parts = kept.get(text);
  if (!parts) {
    parts = [];
    let from = 0;
    for (const m of text.matchAll(/<(\w+)>(.*?)<\/\1>/gs)) {
      if (m.index > from) parts.push({ tag: null, text: text.slice(from, m.index) });
      parts.push({ tag: m[1]!, text: m[2]! });
      from = m.index + m[0].length;
    }
    if (from < text.length) parts.push({ tag: null, text: text.slice(from) });
    kept.set(text, parts);
  }
  return parts;
}
