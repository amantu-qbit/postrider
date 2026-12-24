// The editor: Squire, with the habits changed that get in the way of writing mail. Toolbars and
// shortcuts call the methods here, so both do the same.
import Squire from 'squire-rte';
import { fromOffice } from './office';
import { toFragment, type Origin } from './sanitize';
import { SIGNATURE } from './signature';
import { shortUrl } from './url';

export interface Formats {
  bold: boolean;
  italic: boolean;
  underline: boolean;
  strike: boolean;
  code: boolean;
  quote: boolean;
  list: 'UL' | 'OL' | null;
  align: 'left' | 'center' | 'right';
  /** First name of the font, size in pixels and colours as written, or empty for what is usual. */
  font: string;
  size: string;
  color: string;
  highlight: string;
  link: boolean;
}
export const NO_FORMATS: Formats = { bold: false, italic: false, underline: false, strike: false, code: false, quote: false, list: null, align: 'left', font: '', size: '', color: '', highlight: '', link: false };

export const sameFormats = (a: Formats, b: Formats): boolean => (Object.keys(a) as (keyof Formats)[]).every((k) => a[k] === b[k]);

const ZWS = '\u200b';
/** The original message, once it is part of the text. Only the steps of undo have it, nothing that is stored. */
const ORIGINAL = 'data-original';
const STEP = 40;
const LINES = 'div, p, li, h1, h2, h3, h4, h5, h6, pre, td, th, dd, dt';
const BLOCKS = `${LINES}, ul, ol, dl, table, blockquote, hr, center`;
/** Squire's own keys. The app has one list of shortcuts for everything, see `commands.ts`. */
const KEYS = ['b', 'i', 'u', 'd', '[', ']', 'Shift-5', 'Shift-6', 'Shift-7', 'Shift-8', 'Shift-9'];

/** A line with nothing on it that anybody could see. */
const blank = (n: Node) => n.textContent?.trim() === '' && !(n as Element).querySelector?.('img, li, hr, table');

/** Office programs write these as words, browsers as numbers. */
const WORDS: Record<string, string> = { black: 'rgb(0, 0, 0)', windowtext: 'rgb(0, 0, 0)', white: 'rgb(255, 255, 255)', window: 'rgb(255, 255, 255)' };
const rgb = (color: string) => /^rgba?\((\d+), (\d+), (\d+)(?:, ([\d.]+))?\)$/.exec(WORDS[color.toLowerCase()] ?? color)?.slice(1).map((v) => (v === undefined ? 1 : Number(v)));
/** Black, or grey that is meant as black: how a page writes, not something the user chose. */
function dull(color: string): boolean {
  const c = rgb(color);
  return !!c && Math.max(c[0]!, c[1]!, c[2]!) < 72 && Math.max(c[0]!, c[1]!, c[2]!) - Math.min(c[0]!, c[1]!, c[2]!) < 28;
}
/** White, or grey that is meant as white: how a page writes that is dark itself. */
function pale(color: string): boolean {
  const c = rgb(color);
  return !!c && Math.min(c[0]!, c[1]!, c[2]!) > 190 && Math.max(c[0]!, c[1]!, c[2]!) - Math.min(c[0]!, c[1]!, c[2]!) < 28;
}
function paper(color: string): boolean {
  const c = rgb(color);
  return !!c && (Math.min(c[0]!, c[1]!, c[2]!) > 247 || c[3] === 0);
}

/**
 * Browsers copy the look of a page along with its text. What is only the usual look of that page is
 * taken off: black would be unreadable in the dark theme, here and at the recipient's, and white in
 * the other one.
 */
function plainer(f: DocumentFragment): void {
  // Google Docs wraps everything in a bold element that is not bold.
  for (const b of f.querySelectorAll<HTMLElement>('b, strong')) if (/^(?:normal|400)$/.test(b.style.fontWeight)) b.replaceWith(...b.childNodes);
  for (const e of f.querySelectorAll<HTMLElement>('[style]')) {
    const s = e.style;
    if (/system-ui|-apple-system|BlinkMacSystemFont/i.test(s.fontFamily)) { s.fontFamily = ''; s.fontSize = ''; }
    if (paper(s.backgroundColor)) s.backgroundColor = '';
    if (!s.backgroundColor && (dull(s.color) || (pale(s.color) && !e.closest('[style*="background-color"], [bgcolor]')))) s.color = '';
    for (const name of [...s]) if (/^(?:normal|400|none|0px|start|baseline|disc|initial|auto)$/.test(s.getPropertyValue(name)) && !/^(?:margin|padding|width|height|border|text-align)/.test(name)) s.removeProperty(name);
    if (s.length === 0) e.removeAttribute('style');
  }
}

/** Colours in elements of their own, marked the way Squire marks them, so that it can take them off again. */
function sortColors(f: DocumentFragment): void {
  for (const e of f.querySelectorAll<HTMLElement>('span[style]')) {
    for (const [name, mark] of [['color', 'color'], ['background-color', 'highlight']] as const) {
      const value = e.style.getPropertyValue(name);
      if (!value) continue;
      if (e.style.length === 1 && !e.className) { e.className = mark; break; }
      if (e.className === mark) continue;
      const inner = document.createElement('span');
      inner.className = mark;
      inner.style.setProperty(name, value);
      inner.append(...e.childNodes);
      e.append(inner);
      e.style.removeProperty(name);
    }
    if (e.style.length === 0) e.removeAttribute('style');
  }
}

/** Every line in an element of its own. Otherwise Squire takes the signature itself for a line, and Enter makes two of it. */
function inLines(e: Element): void {
  let line: HTMLElement | null = null;
  for (const n of [...e.childNodes]) {
    if (n instanceof Element && n.matches(BLOCKS)) { line = null; continue; }
    if (!line) {
      if (n instanceof Text && n.data.trim() === '') continue;
      line = document.createElement('div');
      line.dir = 'auto';
      n.before(line);
    }
    line.append(n);
  }
}
/**
 * For Squire, a line break counts only if text or another line break is behind it. It would put a logo below a name beside
 * that name. With one more behind the picture it leaves the first alone, and drops that instead.
 */
function keepLinesOfPictures(f: DocumentFragment): void {
  const counts = (n: Node) => (n.nodeName === 'BR' || (n instanceof Text && n.data.trim() !== '') ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP);
  for (const img of f.querySelectorAll('img')) {
    const block = img.closest(BLOCKS) ?? f;
    const near = document.createTreeWalker(block, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, counts);
    near.currentNode = img;
    if (near.nextNode()) continue;
    near.currentNode = img;
    if (near.previousNode()?.nodeName === 'BR') block.append(document.createElement('br'));
  }
}

let from: Origin = 'clipboard';
function prepare(html: string): DocumentFragment {
  const f = toFragment(from === 'clipboard' ? fromOffice(html) : html, from);
  if (from === 'clipboard') plainer(f);
  else for (const s of f.querySelectorAll(SIGNATURE)) inLines(s);
  keepLinesOfPictures(f);
  sortColors(f);
  for (const e of f.querySelectorAll('span')) if (e.attributes.length === 0) e.replaceWith(...e.childNodes);
  // Every line reads in the direction of its own words. The original message keeps its layout.
  for (const e of f.querySelectorAll(LINES)) if (!e.hasAttribute('dir') && !e.closest('.gmail_quote')) e.setAttribute('dir', 'auto');
  return f;
}

export class Editor extends Squire {
  /** Told about the pictures that came in with pasted text. */
  declare onpictures?: (pictures: HTMLImageElement[]) => void;
  /** Whether this is a signature of the user. Pasted text can call anything one. */
  declare signs?: (html: string) => boolean;
  /** Undo or redo has taken the original message out of the text, or put it back. */
  declare onquote?: (there: boolean) => void;

  constructor(root: HTMLElement) {
    // What is selected is remembered when the browser gets round to telling of it. Whoever goes to a button at once
    // means what is selected now. This has to come before what Squire does then: afterwards it does not look any more.
    let remember = (): void => {};
    root.addEventListener('blur', () => remember(), true);
    super(root, {
      blockTag: 'DIV', blockAttributes: { dir: 'auto' }, addLinks: true, undo: { documentSizeThreshold: 0, undoLimit: 300 },
      sanitizeToDOMFragment: prepare, didError: (e: unknown) => console.error(e),
    });
    for (const k of KEYS) this.setKeyHandler(`Ctrl-${k}`, null).setKeyHandler(`Meta-${k}`, null);
    remember = () => { this.getSelection(); };
    // These would jump to the start and end of the text instead of scrolling a page.
    this.setKeyHandler('PageUp', null).setKeyHandler('PageDown', null);
    this.addEventListener('willPaste', (e) => {
      const { fragment } = (e as CustomEvent<{ fragment: DocumentFragment }>).detail;
      // One that came along with other text is just text, unless it was cut out here. Only one can follow the sender.
      let one = this.signature === null;
      for (const s of fragment.querySelectorAll(SIGNATURE)) if (one && this.signs?.(s.innerHTML)) one = false; else s.removeAttribute('class');
      // Nobody is there to say that one is missing, in a signature.
      if (!this.onpictures) for (const img of fragment.querySelectorAll('img:not([src])')) img.remove();
      const pictures = [...fragment.querySelectorAll('img')];
      for (const img of pictures) img.dataset.pasted = '';
      if (pictures.length > 0) queueMicrotask(() => this.#findPictures());
    });
    this.#pictureKeys();
  }

  /**
   * Formats that do not come from a button of ours: from the menu of the system, or from its keys where the app
   * has no shortcuts. Squire always switches them on, and would put bold text into bold text.
   */
  override _beforeInput(e: InputEvent): void {
    const tag = ({ formatBold: 'B', formatItalic: 'I', formatUnderline: 'U', formatStrikeThrough: 'S' } as const)[e.inputType];
    if (!tag) return super._beforeInput(e);
    e.preventDefault();
    this.toggle(tag);
  }

  /** Loads a draft. Its first line is where writing starts. */
  override setHTML(html: string): Squire {
    from = 'draft';
    try {
      // An empty paragraph is a line and some space below it. The next line would have that space, too,
      // so it becomes two lines: one to write on, and one above the signature.
      return super.setHTML(html.replace(/^\s*<p>(?:<br\s*\/?>)?<\/p>(\s*\S)?/i, (_, more: string | undefined) => `<div><br></div>${more ? `<div><br></div>${more}` : ''}`));
    } finally {
      from = 'clipboard';
    }
  }

  /**
   * Enter. Where a format was switched off, the cursor stands behind it, next to the text and not in
   * it. To look for links, Squire moves the cursor to the nearest letter, which is inside the format
   * again, and the next line would have it. A link can only end where the cursor is in a text.
   */
  override splitBlock(lineBreakOnly: boolean, range: Range = this.getSelection()): Squire {
    const at = range.startContainer;
    const links = this._config.addLinks;
    if (range.collapsed && !(at instanceof Text && at.data.replaceAll(ZWS, '') !== '')) this._config.addLinks = false;
    try {
      super.splitBlock(lineBreakOnly, range);
    } finally {
      this._config.addLinks = links;
    }
    this.#leaveSignature();
    return this;
  }
  /** Below the signature, the user writes again. As a part of it, those words would go when the sender changes. */
  #leaveSignature(): void {
    const { signature } = this;
    const line = signature?.lastElementChild;
    if (!line || line === signature.firstElementChild || !blank(line) || !line.contains(this.getSelection().startContainer)) return;
    signature.after(line);
    const start = document.createRange();
    start.setStart(line, 0);
    this.setSelection(start);
  }

  /** Every step of undo is a copy of the text, so a long one gets fewer of them. */
  override _recordUndoState(range: Range, replace?: boolean): Squire {
    this._config.undo.undoLimit = Math.max(20, Math.min(300, Math.floor(6_000_000 / ((this._undoStack[this._undoIndex]?.length ?? 0) + 1))));
    return super._recordUndoState(range, replace);
  }

  override undo(): Squire { return this.#watching(() => super.undo()); }
  override redo(): Squire { return this.#watching(() => super.redo()); }
  #watching(work: () => Squire): Squire {
    const there = () => this.getRoot().querySelector(`[${ORIGINAL}]`) !== null;
    const before = there();
    work();
    if (there() !== before) this.onquote?.(!before);
    return this;
  }

  // ── Text that comes from the app ──

  /** Puts a stored text at the cursor, for example a template. */
  insertStored(html: string): void {
    from = 'draft';
    try {
      this.insertHTML(html);
    } finally {
      from = 'clipboard';
    }
    this.focus();
  }
  /** Adds the original message below everything else. The cursor stays where it is. */
  appendOriginal(html: string): void {
    this.#change(() => {
      const f = this.#stored(html);
      (f.querySelector('.gmail_quote') ?? f.lastElementChild)?.setAttribute(ORIGINAL, '');
      this.getRoot().append(f);
    });
  }
  // Only in a tag: in the text, the sign before it would be written differently.
  override getHTML(withBookmark?: boolean): string {
    return super.getHTML(withBookmark).replace(/(<div\b[^>]*?) data-original=""/, '$1');
  }
  get signature(): HTMLElement | null {
    return this.getRoot().querySelector<HTMLElement>(SIGNATURE);
  }
  /** Replaces the signature, or adds one above the original message. An empty one is removed. */
  setSignature(html: string): void {
    const old = this.signature;
    if (!old && html === '') return;
    this.#change(() => {
      if (html === '') return old!.remove();
      const next = document.createElement('div');
      next.className = SIGNATURE.slice(1);
      next.dir = 'auto';
      next.append(this.#stored(html));
      inLines(next);
      if (old) return old.replaceWith(next);
      const quote = this.getRoot().querySelector(':scope > .gmail_quote');
      if (quote) quote.before(next);
      else this.getRoot().append(next);
      // One line to write on, and one that keeps the signature apart from it.
      const above = next.previousElementSibling;
      if (above?.previousElementSibling && blank(above)) return;
      const gap = document.createElement('div');
      gap.dir = 'auto';
      gap.append(document.createElement('br'));
      next.before(gap);
    });
  }
  #stored(html: string): DocumentFragment {
    from = 'draft';
    try {
      return prepare(html);
    } finally {
      from = 'clipboard';
    }
  }
  /** Changes something other than what is at the cursor, as one step of undo. */
  #change(work: () => void): void {
    const range = this.getSelection();
    this.saveUndoState(range);
    work();
    // Only if the cursor was in what is gone.
    if (!this.getRoot().contains(range.startContainer)) this.moveCursorToStart();
  }

  // ── What the toolbar does ──

  toggle(tag: 'B' | 'I' | 'U' | 'S'): void {
    if (this.hasFormat(tag)) this.changeFormat(null, { tag });
    else this.changeFormat({ tag });
  }
  list(type: 'UL' | 'OL'): void {
    if (this.#near(type === 'UL' ? 'ul, ol' : 'ol, ul')?.nodeName === type) this.removeList();
    else if (type === 'UL') this.makeUnorderedList();
    else this.makeOrderedList();
    this.focus();
  }
  quote(): void {
    if (this.#near('blockquote')) this.decreaseQuoteLevel();
    else this.increaseQuoteLevel();
    this.focus();
  }
  shift(by: 1 | -1): void {
    if (this.#near('ul, ol')) {
      if (by > 0) this.increaseListLevel();
      else this.decreaseListLevel();
    } else if (by < 0 && this.#near('blockquote')) {
      this.decreaseQuoteLevel();
    } else {
      this.forEachBlock((block) => {
        const side = getComputedStyle(block).direction === 'rtl' ? 'marginRight' : 'marginLeft';
        const next = Math.max(0, Math.min(10 * STEP, (parseFloat(block.style[side]) || 0) + by * STEP));
        block.style[side] = next > 0 ? `${next}px` : '';
        if (block.getAttribute('style') === '') block.removeAttribute('style');
      }, true);
    }
    this.focus();
  }
  align(to: Formats['align']): void {
    this.forEachBlock((block) => {
      const usual = to === 'left' && getComputedStyle(block).direction !== 'rtl';
      block.style.textAlign = usual ? '' : to;
      block.removeAttribute('align');
      if (block.getAttribute('style') === '') block.removeAttribute('style');
    }, true);
    this.focus();
  }
  font(stack: string): void { this.#span('font', stack && `font-family: ${stack}`); }
  size(px: string): void { this.#span('size', px && `font-size: ${px}`); }
  color(color: string): void { this.#span('color', color && `color: ${color}`); }
  highlight(color: string): void { this.#span('highlight', color && `background-color: ${color}`); }
  #span(mark: string, style: string): void {
    this.changeFormat(style ? { tag: 'SPAN', attributes: { class: mark, style } } : null, { tag: 'SPAN', attributes: { class: mark } });
  }
  /** Takes all formatting off the selection. Without one, off what is typed next. */
  plain(): void {
    if (!this.getSelection().collapsed) { this.removeAllFormatting(); this.focus(); return; }
    const f = this.formats();
    for (const [on, tag] of [[f.bold, 'B'], [f.italic, 'I'], [f.underline, 'U'], [f.strike, 'S']] as const) if (on) this.changeFormat(null, { tag });
    if (f.font) this.font('');
    if (f.size) this.size('');
    if (f.color) this.color('');
    if (f.highlight) this.highlight('');
  }

  /** The link at the cursor, or around the selection. */
  link(): HTMLAnchorElement | null {
    return this.#near('a[href]') as HTMLAnchorElement | null;
  }
  /**
   * Makes the selection a link, or changes the one at the cursor. What is typed next goes behind it.
   * A new one without a text shows its address, the way it was typed.
   */
  setLink(url: string, text: string, typed = url): void {
    const old = this.link();
    const range = this.getSelection();
    const end = (link: Element | null) => {
      const after = link ? document.createRange() : this.getSelection().cloneRange();
      if (link) after.selectNodeContents(link);
      after.collapse(false);
      this.setSelection(after).focus();
    };
    if (old) {
      this.saveUndoState(range);
      old.href = url;
      if (text !== '' && text !== old.textContent) old.textContent = text;
      end(old);
    } else if (!range.collapsed && (text === '' || text === this.getSelectedText(range).trim())) {
      this.makeLink(url);
      end(this.link());
    } else {
      const a = document.createElement('a');
      a.href = url;
      a.textContent = text || shortUrl(typed);
      this.insertHTML(a.outerHTML);
      // Next to another link, Squire splits that one and can leave half of it without any text.
      for (const empty of this.getRoot().querySelectorAll('a:empty')) empty.remove();
      this.focus();
    }
  }
  unlink(): void {
    const old = this.link();
    const cursor = this.getSelection();
    if (old && cursor.collapsed) {
      const all = document.createRange();
      all.selectNodeContents(old);
      // The letters stay, but not the nodes they are in, so the cursor is found again by counting.
      const before = document.createRange();
      before.setStart(old, 0);
      before.setEnd(cursor.startContainer, cursor.startOffset);
      const letters = before.toString().length;
      this.setSelection(all).removeLink();
      const plain = this.getSelection().cloneRange();
      const walk = document.createTreeWalker(plain.commonAncestorContainer, NodeFilter.SHOW_TEXT);
      let left = letters;
      for (let t: Node | null = plain.commonAncestorContainer instanceof Text ? plain.commonAncestorContainer : walk.nextNode(); t; t = walk.nextNode()) {
        if (!plain.intersectsNode(t)) continue;
        const from = t === plain.startContainer ? plain.startOffset : 0;
        const size = (t as Text).length - from;
        if (left > size) { left -= size; continue; }
        plain.setStart(t, from + left);
        break;
      }
      plain.collapse(true);
      this.setSelection(plain);
    } else {
      this.removeLink();
    }
    this.focus();
  }

  /** Puts a picture where it was dropped or pasted, even if the user has gone on writing elsewhere. */
  placePicture(attributes: Record<string, string>, at: Range): void {
    if (!this.getRoot().contains(at.commonAncestorContainer)) at = this.getSelection();
    const now = this.getSelection();
    const moved = now.compareBoundaryPoints(Range.START_TO_START, at) !== 0;
    this.saveUndoState(at);
    const img = document.createElement('img');
    for (const [name, value] of Object.entries(attributes)) img.setAttribute(name, value);
    at.collapse(false);
    this.insertElement(img, at);
    if (moved) this.setSelection(now);
  }

  formats(): Formats {
    const range = this.getSelection();
    const look = (name: 'fontFamily' | 'fontSize' | 'color' | 'backgroundColor'): string => {
      for (let e = this.#around(); e && e !== this.getRoot(); e = e.parentElement) if (e.style[name]) return e.style[name];
      return '';
    };
    const block = this.#near(LINES);
    const align = block ? block.style.textAlign || (block.getAttribute('align') ?? '') : '';
    return {
      bold: this.hasFormat('B', null, range.cloneRange()), italic: this.hasFormat('I', null, range.cloneRange()),
      underline: this.hasFormat('U', null, range.cloneRange()), strike: this.hasFormat('S', null, range.cloneRange()),
      code: this.#near('pre, code') !== null, quote: this.#near('blockquote') !== null,
      list: (this.#near('ul, ol')?.nodeName ?? null) as Formats['list'],
      align: align === 'center' || align === 'right' ? align : 'left',
      font: look('fontFamily').split(',')[0]!.replace(/["']/g, '').trim(), size: look('fontSize'), color: look('color'), highlight: look('backgroundColor'),
      link: this.#near('a[href]') !== null,
    };
  }

  /** The innermost element around the cursor, or around all that is selected. */
  #around(): HTMLElement | null {
    // A copy: while the keyboard is elsewhere, for example in the dialog for a link, Squire hands out
    // the selection it remembers, and widening that would replace more than was selected.
    const range = this.getSelection().cloneRange();
    if (!range.collapsed) {
      // The ends of a selection can lie just outside of what it shows, so look at the letters.
      const walk = document.createTreeWalker(this.getRoot(), NodeFilter.SHOW_ALL);
      let first: Node = range.startContainer;
      for (let i = range.startOffset; first.childNodes[i]; i = 0) first = first.childNodes[i]!;
      if (first instanceof Text && first === range.startContainer && range.startOffset === first.length) { walk.currentNode = first; first = walk.nextNode() ?? first; }
      let last: Node = range.endContainer;
      for (let i = range.endOffset; last.childNodes[i - 1]; i = last.childNodes.length) last = last.childNodes[i - 1]!;
      if (last instanceof Text && last === range.endContainer && range.endOffset === 0) { walk.currentNode = last; last = walk.previousNode() ?? last; }
      range.setStartBefore(first);
      range.setEndAfter(last);
    }
    const node = range.commonAncestorContainer;
    return node instanceof HTMLElement ? node : node.parentElement;
  }
  #near(selector: string): HTMLElement | null {
    const root = this.getRoot();
    const found = this.#around()?.closest<HTMLElement>(selector) ?? null;
    return found && found !== root && root.contains(found) ? found : null;
  }

  // ── Where the cursor is, for when the text moves to another window ──

  /** To where writing goes on: behind the text, above the signature and the original message. */
  moveCursorToWriting(): void {
    const root = this.getRoot();
    const below = [...root.children].find((c) => c.matches(`${SIGNATURE}, .gmail_quote`));
    let last: Node | null = below ? below.previousSibling : root.lastChild;
    while (last?.previousSibling && blank(last)) last = last.previousSibling;
    const range = document.createRange();
    if (!last) range.setStart(root, 0);
    else {
      while (last.lastChild && last.lastChild.nodeName !== 'BR') last = last.lastChild;
      if (last instanceof Text) range.setStart(last, last.length);
      else if (last.nodeName === 'IMG') range.setStartAfter(last);
      else range.setStart(last, 0);
    }
    range.collapse(true);
    this.setSelection(range);
  }

  caret(): number[] {
    const root = this.getRoot();
    root.normalize();
    const range = this.getSelection();
    const path = [range.startOffset];
    for (let n: Node = range.startContainer; n !== root && n.parentNode; n = n.parentNode) path.unshift([...n.parentNode.childNodes].indexOf(n as ChildNode));
    return path;
  }
  placeCaret(path: readonly number[]): void {
    let node: Node = this.getRoot();
    for (const i of path.slice(0, -1)) {
      const next = node.childNodes[i];
      if (!next) break;
      node = next;
    }
    const range = document.createRange();
    range.setStart(node, Math.min(path.at(-1) ?? 0, node instanceof CharacterData ? node.length : node.childNodes.length));
    range.collapse(true);
    this.setSelection(range);
  }

  #findPictures(): void {
    const found = [...this.getRoot().querySelectorAll<HTMLImageElement>('img[data-pasted]')];
    for (const img of found) delete img.dataset.pasted;
    if (found.length > 0) this.onpictures?.(found);
  }

  /**
   * A click on a picture selects it, with handles to change its size. Then Squire keeps every key to
   * itself, and Delete would take the words next to the picture along.
   */
  #pictureKeys(): void {
    const resizer = this._imageResizer as unknown as { _currentImage: HTMLElement | null; _deselectImage: () => void; _onKeyDown: (e: KeyboardEvent) => void };
    resizer._onKeyDown = (e: KeyboardEvent) => {
      const picture = resizer._currentImage;
      if (!picture || ['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) return;
      resizer._deselectImage();
      const range = document.createRange();
      range.selectNode(picture);
      const remove = e.key === 'Delete' || e.key === 'Backspace';
      if (!remove) range.collapse(e.key === 'ArrowLeft' || e.key === 'ArrowUp');
      this.focus();
      this.setSelection(range);
      if (remove) this._keyHandlers['Backspace']?.(this, e, this.getSelection());
      if (remove || e.key === 'Escape' || e.key.startsWith('Arrow')) { e.preventDefault(); e.stopPropagation(); }
    };
  }
}
