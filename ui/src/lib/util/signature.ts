// The signature is part of the text, in an element of its own. Changing the sender replaces it, but
// never what the user made of it.

export const SIGNATURE = '.pr-signature';

/** What two pieces of HTML have in common for the eye: text and emphasis, without the wrapping. */
function essence(html: string): string {
  const body = new DOMParser().parseFromString(html, 'text/html').body;
  const names: Record<string, string> = { STRONG: 'B', EM: 'I', STRIKE: 'S', DEL: 'S', INS: 'U' };
  let out = '';
  const line = () => { if (!out.endsWith('\n')) out += '\n'; };
  const walk = (node: Node): void => {
    for (const n of node.childNodes) {
      if (n.nodeType === Node.TEXT_NODE) { out += (n.nodeValue ?? '').replace(/\u200b/g, '').replace(/[\s\u00a0]+/g, ' '); continue; }
      if (!(n instanceof Element) && n.nodeType !== Node.ELEMENT_NODE) continue;
      const e = n as Element;
      if (e.nodeName === 'BR') { line(); continue; }
      if (e.nodeName === 'IMG') { out += `[${e.getAttribute('data-cid') ?? e.getAttribute('src') ?? ''}]`; continue; }
      const name = names[e.nodeName] ?? e.nodeName;
      const block = /^(?:DIV|P|LI|UL|OL|TABLE|TBODY|TR|TD|H[1-6]|BLOCKQUOTE|PRE)$/.test(name);
      if (block) line();
      const mark = /^(?:B|I|U|S|A)$/.test(name) && e.textContent.trim() !== '';
      if (mark) out += `<${name}${name === 'A' ? ` ${e.getAttribute('href') ?? ''}` : ''}>`;
      walk(e);
      if (mark) out += '</>';
      if (block) line();
    }
  };
  walk(body);
  return out.split('\n').map((l) => l.trim()).filter((l) => l !== '').join('\n');
}

/** Whether the signature in a message is still the one that was put there. */
export const sameSignature = (a: string, b: string): boolean => essence(a) === essence(b);

/**
 * Where a signature that the user has changed is in a text without formatting: from which letter to
 * which. `null` if not enough of it is left to be sure. What was written above and below stays.
 */
export function findSignature(text: string, signature: string): [from: number, to: number] | null {
  const own = signature.trim();
  const known = own.split('\n').map((l) => l.trim()).filter((l) => l !== '');
  const gaps = own.match(/\n[ \t]*\n/g)?.length ?? 0;
  const lines = text.split('\n');
  const blank = (i: number) => i < 0 || lines[i]!.trim() === '';
  /** The user can have added something to a line, or taken it out. */
  const alike = (i: number) => { const l = lines[i]!.trim(); return l !== '' && known.some((k) => k === l || (k.length > 3 && l.includes(k)) || (l.length > 3 && k.includes(l))); };
  for (let last = lines.length - 1; last >= 0; last--) {
    if (!alike(last)) continue;
    let first = last, found = 0, strange = 0, gap = 0;
    // A blank line ends it, unless it has some itself. So do more than two lines that nobody knows.
    for (let i = last; i >= 0 && strange <= 2 && gap <= gaps; i--) {
      if (blank(i)) { if (!blank(i - 1)) gap++; }
      else if (alike(i)) { first = i; found++; strange = 0; }
      else strange++;
    }
    if (found * 2 < known.length) continue;
    const start = lines.slice(0, first).reduce((n, l) => n + l.length + 1, 0);
    return [start, start + lines.slice(first, last + 1).join('\n').length];
  }
  return null;
}

/** Without the signature, and without the original message if that was moved into the text. */
function ownPart(html: string): HTMLElement {
  const { body } = new DOMParser().parseFromString(html, 'text/html');
  for (const e of body.querySelectorAll(`${SIGNATURE}, .gmail_quote`)) e.remove();
  return body;
}
/** What the user wrote, for templates. */
export const ownText = (html: string): string => ownPart(html).innerHTML;

/** Whether the user has written nothing but blank lines. */
export function isBlank(html: string): boolean {
  const body = ownPart(html);
  return body.textContent.replace(/[\s\u00a0\u200b]+/g, '') === '' && !body.querySelector('img, hr, table, li');
}
