// What may enter the app's own document: the text in the editor, which can come from the clipboard
// or from a draft written elsewhere. The engine cleans everything it hands out and everything it
// sends; this is for the clipboard, and a second lock on the same door. Mail that is only read never
// comes this way, it is shown in a sandboxed frame.
import DOMPurify from 'dompurify';
import { app } from '$lib/state/app.svelte';
import { resolveLink } from '$lib/state/links';

const TAGS = [
  'a', 'abbr', 'b', 'big', 'blockquote', 'br', 'caption', 'center', 'cite', 'code', 'col', 'colgroup', 'dd', 'del', 'div', 'dl', 'dt', 'em', 'font', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6',
  'hr', 'i', 'img', 'ins', 'kbd', 'li', 'mark', 'ol', 'p', 'pre', 'q', 's', 'samp', 'small', 'span', 'strike', 'strong', 'sub', 'sup', 'table', 'tbody', 'td', 'tfoot', 'th', 'thead', 'tr', 'tt', 'u', 'ul',
];
const ATTRIBUTES = [
  'align', 'alt', 'bgcolor', 'border', 'cellpadding', 'cellspacing', 'class', 'color', 'colspan', 'data-cid', 'data-src', 'dir', 'face', 'height', 'href', 'lang', 'rowspan', 'size', 'span', 'src', 'start', 'style', 'title', 'type', 'valign', 'width',
];
/** How text looks, and nothing that could lay it over the rest of the window or hide it. */
const PROPERTIES = /^(?:color|background-color|direction|text-align(?:-all|-last)?|text-decoration(?:-line|-color|-style)?|text-indent|text-transform|vertical-align|white-space(?:-collapse)?|text-wrap-mode|letter-spacing|line-height|list-style-type|font-(?:family|size|style|weight|variant(?:-caps)?)|(?:max-)?width|(?:max-)?height|border-collapse|border-spacing|(?:margin|padding)-(?:top|right|bottom|left)|border-(?:top|right|bottom|left)-(?:width|style|color)|border-(?:top|bottom)-(?:left|right)-radius)$/;
/** Marks the composer looks for, and those by which other mail programs recognise a quote. */
const CLASSES = new Set(['pr-signature', 'pr-quote', 'pr-blocked', 'gmail_quote', 'gmail_attr', 'gmail_signature']);
/**
 * Where the text comes from. In a draft of ours, `data-src` holds the address of a picture that is not
 * loaded while writing. Copied from a web page, it would smuggle one into the message.
 */
export type Origin = 'draft' | 'clipboard';
let origin: Origin = 'clipboard';
const PICTURE = /^data:image\/(?:png|jpeg|gif|webp|avif|bmp);base64,[a-z0-9+/=\s]+$/i;

/** In pixels, roughly, for text of the usual size. */
const UNITS: Record<string, number> = { '': 1, px: 1, pt: 1.33, pc: 16, in: 96, cm: 37.8, mm: 3.78, q: 0.94, em: 16, rem: 16, ex: 8, ch: 8, vw: 12, vh: 8 };
/** From where to where a size makes sense, and what a hundredth stands for. Outside of that, it only puts text where nobody sees it. */
const SIZES: [name: RegExp, least: number, most: number, percent: number][] = [
  [/^font-size$/, 6, 200, 0.16], [/^line-height$/, 8, 400, 0.14], [/^(?:max-)?width$/, 10, 3000, 6], [/^(?:max-)?height$/, 0, 3000, 6],
  [/^(?:text-indent|(?:margin|padding)-.*)$/, 0, 400, 6], [/^(?:letter|border)-spacing$/, 0, 40, 1], [/^border-.*-width$/, 0, 60, 1],
];
function senseless(name: string, value: string, node: Element): boolean {
  const alpha = /^(?:rgba?|hsla?)\(.*(?:,.*,.*,|\/)\s*([\d.]+)(%?)\s*\)$/i.exec(value);
  if (alpha) return name === 'color' && Number(alpha[1]) / (alpha[2] ? 100 : 1) < 0.3;
  // Text that is higher than its box runs into what is below. The cells of a table grow with it, and a thin line has none.
  if (/^(?:max-)?height$/.test(name) && !/^(?:IMG|TABLE|TR|TD|TH)$/.test(node.nodeName) && node.textContent.trim() !== '') return true;
  const size = SIZES.find(([which]) => which.test(name));
  if (!size) return false;
  const [, least, most, percent] = size;
  return value.split(/\s+/).some((v) => {
    const m = /^([\d.]+)([a-z]*|%)$/i.exec(v);
    if (!m) return false;
    const unit = m[2]!.toLowerCase();
    // Without a unit, the height of a line is a multiple of its letters.
    const px = Number(m[1]) * (unit === '%' ? percent : unit === '' && name === 'line-height' ? 14 : (UNITS[unit] ?? NaN));
    return !(px >= (name.endsWith('width') && node.textContent.trim() === '' ? 0 : least) && px <= most);
  });
}

function cleanStyle(text: string, node: Element): string {
  const probe = document.createElement('span').style;
  probe.cssText = text;
  for (const name of [...probe]) {
    const value = probe.getPropertyValue(name);
    // No addresses, no variables of the app, nothing outside its box and no invisible text.
    const strange = /[(\\]/.test(value.replace(/^(?:rgba?|hsla?)\([\d.,%\s/a-z]*\)$/i, '')) || /(?:^|\s)-\d/.test(value);
    if (!PROPERTIES.test(name) || strange || value === 'transparent' || value === 'initial' || senseless(name, value, node)) probe.removeProperty(name);
  }
  return probe.cssText;
}
const pictureAllowed = (src: string) => /^cid:[^\s"'<>]+$/i.test(src) || PICTURE.test(src) || (app.resourceBase !== '' && src.startsWith(`${app.resourceBase}/`) && !src.includes('..'));

/** Pictures of a web page. They are not taken over, and whoever copied them has to hear that. */
const webPictures = new WeakSet<Node>();
/** Nobody has seen these: they tell the sender who reads. */
const invisible = (img: Element) => ['width', 'height'].some((side) => /^[0-2](?:px)?$/.test(img.getAttribute(side) ?? ''));

let purifier: ReturnType<typeof DOMPurify> | undefined;
function purify(): ReturnType<typeof DOMPurify> {
  if (purifier) return purifier;
  // An instance of its own, because hooks apply to everything an instance cleans.
  purifier = DOMPurify(window as unknown as Parameters<typeof DOMPurify>[0]);
  purifier.addHook('uponSanitizeAttribute', (node, a) => {
    if (a.attrName === 'style') a.attrValue = cleanStyle(a.attrValue, node);
    else if (a.attrName === 'class') a.attrValue = a.attrValue.split(/\s+/).filter((c) => CLASSES.has(c)).join(' ');
    else if (a.attrName === 'src') {
      a.keepAttr = node.nodeName === 'IMG' && pictureAllowed(a.attrValue);
      if (!a.keepAttr && origin === 'clipboard' && /^(?:https?:)?\/\//i.test(a.attrValue) && !invisible(node)) webPictures.add(node);
    }
    else if (a.attrName === 'data-src') a.keepAttr = node.nodeName === 'IMG' && origin === 'draft' && /^https?:\/\//i.test(a.attrValue);
    else if (a.attrName === 'href') {
      // Links in a message that is shown have internal addresses, and the real one as their title.
      if (/^pr-link:/i.test(a.attrValue)) a.attrValue = resolveLink(a.attrValue)?.url ?? node.getAttribute('title') ?? '';
      a.keepAttr = /^(?:https?|mailto|tel):/i.test(a.attrValue.trim());
    }
    if ((a.attrName === 'style' || a.attrName === 'class') && a.attrValue === '') a.keepAttr = false;
  });
  // A picture we may not show would be sent all the same, so it goes completely.
  purifier.addHook('afterSanitizeAttributes', (node) => { if (node.nodeName === 'IMG' && !node.hasAttribute('src') && !node.hasAttribute('data-src') && !webPictures.has(node)) node.remove(); });
  return purifier;
}

/** Ready to be inserted into the page. In the place of a picture from the web there is one without an address, for the editor to deal with. */
export function toFragment(html: string, from: Origin = 'clipboard'): DocumentFragment {
  origin = from;
  const fragment = purify().sanitize(html, {
    ALLOWED_TAGS: TAGS, ALLOWED_ATTR: ATTRIBUTES, ALLOW_DATA_ATTR: false, ALLOW_ARIA_ATTR: false, ALLOW_UNKNOWN_PROTOCOLS: true, ALLOWED_URI_REGEXP: /^(?:https?|mailto|tel|cid|data:image|[a-z]+:)/i,
    RETURN_DOM_FRAGMENT: true,
  });
  return fragment ? document.importNode(fragment, true) : document.createDocumentFragment();
}
export function clean(html: string, from: Origin = 'clipboard'): string {
  const holder = document.createElement('div');
  holder.append(toFragment(html, from));
  for (const img of holder.querySelectorAll('img:not([src], [data-src])')) img.remove();
  return holder.innerHTML;
}
