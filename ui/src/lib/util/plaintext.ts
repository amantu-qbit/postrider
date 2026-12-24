// Between text with formatting and text without. Both directions run on parsed documents that are not
// part of the page, so nothing in them is loaded or runs.
import { sameAddress } from './recipients';

const BLOCKS = new Set(['ADDRESS', 'BLOCKQUOTE', 'CAPTION', 'CENTER', 'DD', 'DIV', 'DL', 'DT', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'HR', 'LI', 'OL', 'P', 'PRE', 'TABLE', 'TBODY', 'TFOOT', 'THEAD', 'TR', 'UL']);
/** Elements that mail programs show with space above and below. */
const SPACED = new Set(['P', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'BLOCKQUOTE', 'DL']);

class Writer {
  lines: string[] = [];
  line = '';
  /** Something was written to the line, even if it is empty: a blank line is meant to be there. */
  open = false;
  /** Asked for by paragraphs, and only once between two of them. */
  gap = false;

  text(s: string): void {
    if (s === '') return;
    this.#space();
    this.line += s;
    this.open = true;
  }
  /** Ends the line if there is one. Spaces at its end are only visible if they are of the lasting kind. */
  end(): void {
    if (!this.open) return;
    this.lines.push(this.line.replace(/ +$/, '').replaceAll('\u00a0', ' '));
    this.line = '';
    this.open = false;
  }
  /** Ends the line even if there is nothing on it. */
  break(): void {
    this.#space();
    this.open = true;
    this.end();
  }
  #space(): void {
    if (this.gap && !this.open && this.lines.length > 0 && this.lines.at(-1) !== '') this.lines.push('');
    this.gap = false;
  }
}

function linkText(a: HTMLAnchorElement): string {
  const href = (a.getAttribute('href') ?? '').trim();
  const text = a.textContent.trim();
  const bare = href.replace(/^mailto:/i, '').replace(/\/$/, '');
  if (!/^(?:https?|mailto|tel):/i.test(href) || text === '' || sameAddress(text.replace(/\/$/, ''), bare) || `https://${text}`.replace(/\/$/, '') === bare || `http://${text}`.replace(/\/$/, '') === bare) return '';
  return ` <${href.replace(/^mailto:/i, '')}>`;
}

/** Whether a `<br>` is only there to give an empty line some height, or ends the last line of a block. */
function padding(br: Element): boolean {
  let n: Node | null = br;
  while (n) {
    for (let s: Node | null = n.nextSibling; s; s = s.nextSibling) {
      if (s.nodeType === Node.ELEMENT_NODE) return BLOCKS.has(s.nodeName);
      if (/[^ \t\r\n]/.test(s.textContent ?? '')) return false;
    }
    n = n.parentNode;
    if (!n || BLOCKS.has(n.nodeName) || n.nodeName === 'BODY' || n.nodeName === 'TD') return true;
  }
  return true;
}

const lasting = (s: string) => s.replaceAll(' ', '\u00a0');

function write(node: Node, w: Writer, pre: boolean): void {
  for (const child of node.childNodes) {
    if (child.nodeType === Node.TEXT_NODE) {
      const data = child.nodeValue ?? '';
      if (pre) {
        const lines = data.split('\n');
        lines.forEach((l, i) => { if (i > 0) w.break(); w.text(lasting(l)); });
        continue;
      }
      let s = data.replace(/[ \t\r\n]+/g, ' ');
      if (s.startsWith(' ') && (!w.open || w.line.endsWith(' '))) s = s.slice(1);
      w.text(s);
      continue;
    }
    if (!(child instanceof Element) && child.nodeType !== Node.ELEMENT_NODE) continue;
    const e = child as HTMLElement;
    const name = e.nodeName;
    if (name === 'BR') { if (!padding(e) || !w.open) w.break(); continue; }
    if (name === 'STYLE' || name === 'SCRIPT' || name === 'TITLE') continue;
    if (name === 'IMG') { const alt = e.getAttribute('alt')?.trim(); if (alt) w.text(`[${alt}]`); continue; }
    if (name === 'HR') { w.end(); w.text('-'.repeat(30)); w.end(); continue; }
    if (name === 'A') { write(e, w, pre); w.text(linkText(e as HTMLAnchorElement)); continue; }
    if (name === 'TD' || name === 'TH') { if (e.previousElementSibling) w.text('\t'); write(e, w, pre); continue; }
    if (!BLOCKS.has(name)) { write(e, w, pre); continue; }

    w.end();
    if (SPACED.has(name)) w.gap = true;
    if (name === 'BLOCKQUOTE') {
      const inner = new Writer();
      write(e, inner, pre);
      inner.end();
      for (const l of inner.lines) { w.text(lasting(l.startsWith('>') ? `>${l}` : `> ${l}`.trimEnd())); w.end(); }
    } else if (name === 'LI') {
      const inner = new Writer();
      write(e, inner, pre);
      inner.end();
      const list = e.parentElement;
      const at = list?.nodeName === 'OL' ? `${Number(list.getAttribute('start') ?? 1) + [...list.children].filter((c) => c.nodeName === 'LI').indexOf(e)}. ` : '- ';
      (inner.lines.length > 0 ? inner.lines : ['']).forEach((l, i) => { w.text(lasting(i === 0 ? at + l : ' '.repeat(at.length) + l)); w.end(); });
    } else if ((name === 'UL' || name === 'OL') && /^[OU]L$/.test(e.parentElement?.nodeName ?? '')) {
      // A list directly inside another, which is how the editor writes the next level.
      const inner = new Writer();
      write(e, inner, pre);
      inner.end();
      for (const l of inner.lines) { w.text(lasting(`  ${l}`)); w.end(); }
    } else {
      write(e, w, pre || name === 'PRE');
    }
    w.end();
    if (SPACED.has(name)) w.gap = true;
  }
}

const parse = (html: string) => new DOMParser().parseFromString(html, 'text/html').body;

/** The text as it would be typed without formatting: lists with dashes, quotes with `>`. */
export function htmlToText(html: string): string {
  const w = new Writer();
  write(parse(html), w, false);
  w.end();
  return w.lines.join('\n').replace(/\u200b/g, '');
}

const escape = (s: string) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

/** One element for each line. Spaces that HTML would swallow become ones it keeps. */
export function textToHtml(text: string): string {
  return text.replace(/\r\n?/g, '\n').split('\n').map((line) => {
    const s = escape(line).replaceAll('\t', '    ').replace(/^ | (?= )| $/g, '&nbsp;');
    return `<div dir="auto">${s || '<br>'}</div>`;
  }).join('');
}

/** Whether something would be lost without formatting. Links that show their address are not. */
export function hasFormatting(html: string): boolean {
  const body = parse(html);
  if (body.querySelector('img, table, ul, ol, blockquote, pre, h1, h2, h3, h4, h5, h6, hr, font')) return true;
  for (const e of body.querySelectorAll<HTMLElement>('b, strong, i, em, u, s, strike, del, code, sub, sup, mark, big, small, tt, a, [style], [align]')) {
    if (e.textContent.trim() === '') continue;
    if (e.nodeName === 'A' && linkText(e as HTMLAnchorElement) === '') continue;
    return true;
  }
  return false;
}
