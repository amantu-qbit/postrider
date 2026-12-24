<script lang="ts">
  // The text of a message, with formatting or without, and the pictures in it.
  import type { DraftAttachment } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { rememberPictures } from '$lib/util/copied';
  import { NO_FORMATS, sameFormats, type Editor, type Formats } from '$lib/util/editor';
  import { BLANK, forEditor, forStorage } from '$lib/util/pictures';
  import { sameSignature } from '$lib/util/signature';
  import { copiedHere } from '../BodyFrame.svelte';
  import RichText from '../RichText.svelte';
  import LinkBubble from './LinkBubble.svelte';
  import PlainText from './PlainText.svelte';

  interface Props {
    entry: OpenDraft;
    /** `null` while there is no formatting. */
    editor: Editor | null;
    formats: Formats;
    onlink: () => void;
  }
  let { entry, editor = $bindable(null), formats = $bindable(NO_FORMATS), onlink }: Props = $props();

  let plain: { insert: (text: string) => void } | null = null;
  let box = $state.raw<HTMLDivElement>();
  const SHOWN = /^image\/(?:png|jpeg|gif|webp|avif|bmp)$/;
  /** Wider ones are shown and sent smaller, unless the user pulls them larger. */
  const WIDEST = 640;

  /** Puts text at the cursor, whatever the kind of text. */
  export function insert(text: string): void {
    if (editor) { editor.focus(); editor.insertPlainText(text, false); } else plain?.insert(text);
  }

  // ── The editor ──

  let unmount = () => {};
  let frame = 0;
  function follow(e: Editor): void {
    if (e !== editor) connect(e);
    // Once for each picture on screen, however often the cursor moves.
    if (frame === 0) frame = requestAnimationFrame(() => {
      frame = 0;
      if (e !== editor) return;
      const now = e.formats();
      // The toolbar has nothing to do while only letters are added. What is shown next to a link depends on which one it is.
      if (now.link || !sameFormats(now, formats)) formats = now;
    });
  }
  function connect(e: Editor): void {
    editor = e;
    unmount = entry.mount({
      read: () => forStorage(e.getHTML(), entry.pasted),
      write: (html) => { e.setHTML(forEditor(html, entry.draft.attachments)); e.moveCursorToWriting(); },
      focus: () => e.focus(),
      caret: () => e.caret(),
      sign: (old, next, sure) => {
        const here = e.signature;
        // One that was deleted stays deleted.
        if (!here && old.trim() !== '') return true;
        if (here && !sure && !sameSignature(here.innerHTML, old)) return false;
        e.setSignature(next);
        return true;
      },
    });
    if (entry.caret) e.placeCaret(entry.caret); else e.moveCursorToWriting();
    entry.caret = null;
    e.onpictures = adopt;
    e.signs = (html) => app.accounts.some((a) => a.identities.some((i) => i.signature_html.trim() !== '' && sameSignature(html, i.signature_html)));
    e.onquote = (there) => entry.quoteMoved(there);
  }
  function leave(): void {
    cancelAnimationFrame(frame);
    frame = 0;
    unmount();
    editor = null;
    formats = NO_FORMATS;
  }

  // ── Pictures ──

  interface Point { x: number; y: number }
  /** With `into`, pictures go into the text, if it can hold any. Everything else is attached. */
  export function take(files: readonly File[], point: Point | undefined, into: boolean): void {
    const at = editor && into ? rangeAt(point) : null;
    for (const f of files) if (at && SHOWN.test(f.type)) entry.files.add([f], placed(at)); else entry.files.add([f]);
  }
  export function takePaths(paths: readonly string[], point: Point | undefined, into: boolean): void {
    const at = editor && into ? rangeAt(point) : null;
    for (const p of paths) if (at && /\.(?:png|jpe?g|gif|webp|avif|bmp)$/i.test(p)) entry.files.addPaths([p], placed(at)); else entry.files.addPaths([p]);
  }
  function rangeAt(point: Point | undefined): Range | null {
    if (!editor) return null;
    if (!point) return editor.getSelection().cloneRange();
    const doc = document as Document & { caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node; offset: number } | null };
    const p = doc.caretPositionFromPoint?.(point.x, point.y);
    const range = p ? document.createRange() : document.caretRangeFromPoint?.(point.x, point.y);
    if (p) range!.setStart(p.offsetNode, p.offset);
    // Below the last line, or next to the text.
    return range && editor.getRoot().contains(range.startContainer) ? range : editor.getSelection().cloneRange();
  }
  const placed = (at: Range) => async (a: DraftAttachment): Promise<void> => {
    if (a.content_id === null || a.preview_url === null) return;
    const attributes = { src: a.preview_url, 'data-cid': a.content_id, alt: a.name, ...(await sized(a.preview_url)) };
    // The window can have been closed, or moved, while the picture was on its way.
    const now = entry.handle?.editor();
    if (now) return now.placePicture(attributes, at);
    const text = new DOMParser().parseFromString(entry.draft.html, 'text/html').body;
    const line = document.createElement('div');
    const img = document.createElement('img');
    for (const [name, value] of Object.entries(attributes)) img.setAttribute(name, value);
    line.append(img);
    const below = [...text.children].find((c) => c.matches('.pr-signature, .gmail_quote'));
    if (below) below.before(line); else text.append(line);
    entry.change({ html: forStorage(text.innerHTML) });
  };
  async function sized(url: string): Promise<{ width?: string; height?: string }> {
    const img = new Image();
    img.src = url;
    try { await img.decode(); } catch { return {}; }
    const width = Math.min(WIDEST, img.naturalWidth);
    return width > 0 ? { width: `${width}`, height: `${Math.round((img.naturalHeight * width) / img.naturalWidth)}` } : {};
  }

  /** Pictures that came along with pasted text. They only stay if they can be sent. */
  function adopt(pictures: HTMLImageElement[]): void {
    const waiting = new Map<string, HTMLImageElement[]>();
    let lost = 0;
    for (const img of pictures) {
      const src = img.getAttribute('src') ?? '';
      // Cut out here and put in somewhere else. Copied from another message, it is not attached to this one.
      const own = entry.draft.attachments.find((a) => a.content_id !== null && a.content_id === img.dataset.cid);
      if (own) { img.src = own.preview_url ?? BLANK; continue; }
      delete img.dataset.cid;
      if (entry.pasted.has(src)) { img.dataset.cid = entry.pasted.get(src)!; continue; }
      waiting.set(src, [...(waiting.get(src) ?? []), img]);
    }
    for (const [src, images] of waiting) {
      const data = /^data:(image\/[a-z]+);base64,(.+)$/is.exec(src);
      const address = app.resourceBase !== '' && src.startsWith(`${app.resourceBase}/`) ? /^\/part\/(\d+)\/([^/?#]+)/.exec(src.slice(app.resourceBase.length)) : null;
      // The original message can have been part of the text already.
      const part = address && (Number(address[1]) === entry.draft.related || copiedHere(images[0]!.src)) ? address : null;
      const name = images[0]!.alt.trim().slice(0, 80) || 'picture';
      const here = () => [...(editor?.getRoot().querySelectorAll<HTMLImageElement>('img[data-pending]') ?? [])].filter((img) => img.getAttribute('src') === src);
      const done = (a: DraftAttachment) => {
        if (a.content_id === null) return;
        entry.pasted.set(src, a.content_id);
        for (const img of here()) { img.dataset.cid = a.content_id; delete img.dataset.pending; }
        entry.touch();
      };
      const givenUp = () => { for (const img of here()) img.remove(); entry.touch(); };
      if (data && SHOWN.test(data[1]!)) entry.files.addData(/\.\w{3,4}$/.test(name) ? name : `${name}.${data[1]!.slice(6).replace('jpeg', 'jpg')}`, data[1]!, data[2]!.replace(/\s/g, ''), done, givenUp);
      else if (part) entry.files.addPart(name, Number(part[1]), decodeURIComponent(part[2]!), done, givenUp);
      else { lost += images.length; for (const img of images) img.remove(); continue; }
      for (const img of images) img.dataset.pending = '1';
    }
    if (lost > 0) toasts.show(lost === 1 ? 'A picture could not be copied along. Save it first, then add it as a file.' : `${lost} pictures could not be copied along. Save them first, then add them as files.`);
  }

  /**
   * The empty space below the text belongs to the text. The browser goes to the nearest line there, which is
   * the last one of the signature, and what is typed next would become a part of that.
   */
  function onclick(e: MouseEvent): void {
    const signature = editor?.signature;
    if (!signature || e.target !== editor!.getRoot() || signature.nextElementSibling || e.clientY <= signature.getBoundingClientRect().bottom) return;
    // Not after something was marked with the mouse up to here.
    if (editor!.getSelection().collapsed) editor!.moveCursorToWriting();
  }

  const remember = () => rememberPictures(editor?.getSelection());
  function onpaste(e: ClipboardEvent): void {
    const files = [...(e.clipboardData?.files ?? [])];
    if (files.length === 0) return;
    // Office programs send a picture of the text along with the text. The text is what is meant.
    const html = e.clipboardData!.getData('text/html');
    const text = html ? (new DOMParser().parseFromString(html, 'text/html').body.textContent ?? '').trim() : e.clipboardData!.getData('text/plain').trim();
    if (text !== '') return;
    e.preventDefault();
    e.stopPropagation();
    take(files, undefined, true);
  }
</script>

<!-- Pasted files are caught here before the editor sees them. A click below the last line means the text, too. -->
<!-- svelte-ignore a11y_no_static_element_interactions, a11y_click_events_have_key_events -->
<div bind:this={box} class="body" {@attach toasts.keepOff(1)} {onclick} onpastecapture={onpaste} oncopycapture={remember} oncutcapture={remember} onmousedown={(e) => { if (e.target === box) { e.preventDefault(); entry.focusText(); } }}>
  {#if entry.draft.plain_text}
    <PlainText html={entry.draft.html} label="Message" onchange={() => entry.touch()} onready={(view) => {
      plain = view;
      const off = entry.mount(view);
      if (entry.caret) view.place(entry.caret);
      entry.caret = null;
      return () => { off(); plain = null; };
    }} />
  {:else}
    <RichText html={forEditor(entry.draft.html, entry.draft.attachments)} label="Message" onchange={() => entry.touch()} oncursor={follow} onleave={leave} />
    {#if formats.link && editor && box}<LinkBubble {editor} {formats} {box} onedit={onlink} />{/if}
  {/if}
</div>

<style>
  .body { position: relative; flex: 1 0 auto; display: flex; flex-direction: column; padding: 12px 0 8px; font-size: 14px; }
  .body > :global(.rich) { flex: 1 0 auto; min-height: 0; }
  .body :global(.rich img[data-pending]) { opacity: 0.5; }
</style>
