// What Word, Excel and Google Sheets put on the clipboard. How a table looks stands in a style sheet there, and
// a list is a row of paragraphs that begin with a dot. Cleaning takes the style sheet away and leaves the dots,
// so both are written the way a message needs them before that: the look on the cells, and lists as lists.
//
// Fonts and sizes of ordinary text stay behind on purpose. It takes on the look of the message.

type Rules = Map<string, CSSStyleDeclaration[]>;

const CELL = /^(?:background-color|color|text-align(?:-all|-last)?|vertical-align|white-space(?:-collapse)?|text-wrap-mode|(?:border|padding)-.*)$/;
/** What a class says about a cell is meant. What stands there for every cell is only the usual font of that program. */
const MARKED = /^(?:font-(?:weight|style|size)|text-decoration-line)$/;
const PARAGRAPH = /^margin-(?:top|bottom)$/;
/** One element, one class, or both. Nothing else is written by these programs. */
const SIMPLE = /^([a-z][a-z0-9]*)?(\.[\w-]+)?$/i;

function rulesOf(doc: Document): Rules {
  const rules: Rules = new Map();
  for (const { textContent } of doc.querySelectorAll('style')) {
    // It belongs to no page: nothing in it has an effect here, and nothing is loaded.
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(textContent);
    for (const rule of sheet.cssRules) {
      if (!('selectorText' in rule)) continue;
      const { selectorText, style: look } = rule as CSSStyleRule;
      for (const part of selectorText.split(',')) {
        const m = SIMPLE.exec(part.trim());
        if (!m?.[0]) continue;
        const name = `${m[1]?.toLowerCase() ?? ''}${m[2] ?? ''}`;
        rules.set(name, [...(rules.get(name) ?? []), look]);
      }
    }
  }
  return rules;
}

function look(doc: Document, rules: Rules): void {
  if (rules.size === 0) return;
  for (const e of doc.querySelectorAll<HTMLElement>('table, tr, th, td, p, h1, h2, h3, h4, h5, h6')) {
    const tag = e.localName;
    const paragraph = !/^t/.test(tag);
    const classes = [...e.classList];
    // From what counts most to what counts least; each only fills what is still open.
    for (const name of [...classes.map((c) => `${tag}.${c}`), ...classes.map((c) => `.${c}`), tag]) {
      for (const from of (rules.get(name) ?? []).toReversed()) {
        for (const property of from) {
          if (!(paragraph ? PARAGRAPH : CELL).test(property) && (paragraph || name === tag || !MARKED.test(property))) continue;
          if (e.style.getPropertyValue(property) === '') e.style.setProperty(property, from.getPropertyValue(property));
        }
      }
    }
  }
}

function lists(doc: Document): void {
  /** The lists that are open, from the outermost to the one of this line. */
  let open: HTMLElement[] = [];
  for (const p of doc.querySelectorAll<HTMLElement>('p[style*="mso-list" i]')) {
    const level = Number(/mso-list:[^;]*\blevel(\d)/i.exec(p.getAttribute('style')!)?.[1] ?? 0);
    const mark = [...p.querySelectorAll<HTMLElement>('[style*="mso-list" i]')].find((e) => /mso-list:\s*ignore/i.test(e.getAttribute('style')!));
    if (level === 0 || !mark) continue;
    const said = mark.textContent.trim();
    // "o" is the second kind of dot.
    const number = /^\(?(?:(\d{1,4})|[a-z]{1,4})[.)]/i.exec(said);
    const kind = number ? 'OL' : 'UL';
    if (p.previousElementSibling !== open[0]) open = [];
    open = open.slice(0, level);
    if (open.length === level && open.at(-1)!.nodeName !== kind) open.pop();
    while (open.length < level) {
      const list = doc.createElement(kind);
      if (number?.[1] && number[1] !== '1') list.setAttribute('start', number[1]);
      const letter = /^\(?([ai])[.)]/i.exec(said)?.[1];
      if (letter) list.setAttribute('type', letter);
      const above = open.at(-1);
      if (above) (above.lastElementChild ?? above.appendChild(doc.createElement('li'))).append(list);
      else p.before(list);
      open.push(list);
    }
    // The dot and the blanks behind it, with the elements that hold nothing else.
    let dot: Element = mark;
    while (dot.parentElement && dot.parentElement !== p && dot.parentElement.textContent.trim() === said) dot = dot.parentElement;
    dot.remove();
    const line = doc.createElement('li');
    line.append(...p.childNodes);
    open.at(-1)!.append(line);
    p.remove();
  }
}

/** Every text in a cell of Word is a paragraph. Whoever reads a message as text would get each cell on a line of its own. */
function cells(doc: Document): void {
  for (const cell of doc.querySelectorAll<HTMLElement>('td, th')) {
    const p = cell.firstElementChild;
    if (!(p instanceof HTMLParagraphElement) || cell.textContent.trim() !== p.textContent.trim() || cell.childElementCount > 1) continue;
    const side = p.style.textAlign || p.align;
    if (side && cell.style.textAlign === '') cell.style.textAlign = side;
    p.replaceWith(...p.childNodes);
  }
}

/** The same text, as far as it comes from such a program. Anything else is returned as it is. */
export function fromOffice(html: string): string {
  if (!/<style|mso-|<col\b/i.test(html)) return html;
  const doc = new DOMParser().parseFromString(html, 'text/html');
  // Whoever copied it did not see this either.
  for (const e of doc.querySelectorAll('[style*="mso-hide:all" i], [style*="display:none" i], [style*="display: none" i]')) e.remove();
  look(doc, rulesOf(doc));
  lists(doc);
  cells(doc);
  return doc.body.innerHTML;
}
