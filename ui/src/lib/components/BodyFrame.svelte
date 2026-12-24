<script lang="ts" module>
  import { pictureCopied, rememberPictures } from '$lib/util/copied';

  /** Frames that show mail, for copying from whichever holds the selection. */
  const frames = new Set<HTMLIFrameElement>();

  /** Copies text selected inside a message. Returns whether there was any. */
  export function copyFromFrames(): boolean {
    for (const f of frames) {
      const s = f.contentDocument?.getSelection();
      if (!s || s.isCollapsed) continue;
      rememberPictures(s);
      return f.contentDocument!.execCommand('copy');
    }
    return false;
  }
  /**
   * Whether a picture that is being pasted was copied from a message here. What is still selected
   * counts as well: the menu of the system copies without telling.
   */
  export function copiedHere(address: string): boolean {
    for (const f of frames) rememberPictures(f.contentDocument?.getSelection());
    return pictureCopied(address);
  }
</script>

<script lang="ts">
  // Shows a message in a frame that cannot run scripts, load anything from the network, or submit
  // forms. The engine has already removed all of that; the frame is the second, independent wall.
  import { app } from '$lib/state/app.svelte';
  import { followLink, resolveLink } from '$lib/state/links';
  import { keepShapes } from '$lib/util/shape';
  import { onMount } from 'svelte';

  interface Props {
    html: string;
    /** The message brings no design of its own, so it can follow the theme of the app. */
    plain: boolean;
    title: string;
    /** How many of the pictures that belong here could not be loaded. */
    onmissing?: (pictures: number) => void;
  }
  let { html, plain, title, onmissing }: Props = $props();

  let frame: HTMLIFrameElement;
  /** At first that of the bars which stand here while the text is loaded. */
  let height = $state(74);
  let hovered = $state('');

  /**
   * The demo has no origin of its own where it is shown in somebody else's sandbox, and cannot look into its
   * frames. The height is a guess then, and whatever has no room can be scrolled to.
   */
  let blind = $state(false);
  function guess(): number {
    const { body } = new DOMParser().parseFromString(html, 'text/html');
    const blocks = 'p, div, li, td, pre, h1, h2, h3, blockquote';
    const lines = [...body.querySelectorAll(blocks)].filter((b) => !b.querySelector(blocks))
      .reduce((n, b) => n + Math.ceil(b.textContent!.trim().length / Math.max(20, frame.clientWidth / 7)) + b.querySelectorAll('br').length + 0.6, 1);
    return Math.min(460, Math.round(lines * 22) + 160 * body.querySelectorAll('img').length);
  }

  const dark = $derived(app.dark && plain);
  const css = $derived(`
    :root { color-scheme: ${dark ? 'dark' : 'light'}; }
    html { overflow: auto ${blind ? 'auto' : 'hidden'}; }
    body { margin: 0; padding: 1px 0; font: 14px/1.55 system-ui, -apple-system, 'Segoe UI', Roboto, 'Noto Sans', Ubuntu, Cantarell, sans-serif;
      color: ${dark ? '#e8eaef' : '#171a21'}; background: transparent; overflow-wrap: break-word; }
    body > :first-child { margin-top: 0; } body > :last-child { margin-bottom: 0; }
    /* Not every anchor leads somewhere. Old designs mark places with them, or have lost their address on the way here. */
    :where(a[href]) { color: ${dark ? '#8cabff' : '#2853cc'}; } img { max-width: 100%; }
    /* A picture that is kept away takes up the room it will need. */
    :where(img.pr-blocked) { display: inline-block; }
    pre { white-space: pre-wrap; } blockquote { margin: 0 0 0 2px; padding-left: 12px; border-left: 2px solid ${dark ? '#3a404b' : '#cdd2db'}; color: ${dark ? '#a7adba' : '#4a5160'}; }
    details.pr-quote { margin: 12px 0; } details.pr-quote > summary { display: inline-block; list-style: none; cursor: default; padding: 0 9px; border-radius: 8px;
      background: ${dark ? '#2c3039' : '#dfe2e9'}; font-size: 11px; line-height: 16px; letter-spacing: 1px;
      color: ${dark ? '#e8eaef' : '#171a21'}; visibility: visible; text-indent: 0; /* A message around it can say otherwise. */ } summary::-webkit-details-marker { display: none; }
    details.pr-quote[open] > summary { margin-bottom: 10px; }
    /* What somebody else wrote stays in its place, and lies over nothing that was written about it. */
    blockquote, details.pr-quote { display: flow-root; overflow-y: clip; }
    ${plain ? ':where(div, p, li, pre, blockquote):not([dir]) { unicode-bidi: plaintext; }' : ''}
    @media print { details.pr-quote > summary { display: none; } }`);

  const csp = $derived(`default-src 'none'; img-src ${app.resourceBase || "'none'"} data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'`);
  const doc = $derived(`<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${csp.replaceAll('"', '')}"><meta name="referrer" content="no-referrer"><base target="_blank"><style>${css}</style></head><body>${html}</body></html>`);

  let observer: ResizeObserver | undefined;
  // Mail sized relative to the window would grow with its own frame, forever.
  let growths = 0;
  function measure(): void {
    const body = frame.contentDocument?.body;
    if (!body) return;
    const root = frame.contentDocument!.documentElement;
    const bar = root.scrollWidth > root.clientWidth ? 14 : 0;
    const next = Math.ceil(Math.max(body.getBoundingClientRect().height, body.scrollHeight)) + bar;
    if (next === height) return;
    // It may well grow with each of its pictures.
    if (next > height && ++growths > 40 + 2 * body.ownerDocument.images.length) return;
    height = next;
  }

  /** A link has one tooltip and one name for screen readers: where it leads. Whatever is inside of it could show another place. */
  function unmask(d: Document): void {
    for (const a of d.querySelectorAll('a[href]')) {
      for (const el of [a, ...a.querySelectorAll('*')]) for (const name of ['title', 'aria-label', 'aria-labelledby', 'aria-describedby', 'aria-description']) el.removeAttribute(name);
      const to = resolveLink(a.getAttribute('href') ?? '');
      if (to) a.setAttribute('title', to.url);
    }
  }
  const anchorOf = (e: Event) => (e.target as Element | null)?.closest?.('a[href]') ?? null;
  /** Listeners would hear nothing of it in WebKit, see below. */
  const lost = (d: Document) => [...d.images].filter((i) => i.getAttribute('src') && i.complete && i.naturalWidth === 0);
  /** Asks once more for the pictures that could not be loaded. */
  export async function again(): Promise<void> {
    const d = frame.contentDocument;
    if (!d) return;
    const all = lost(d);
    for (const i of all) i.setAttribute('src', i.getAttribute('src')!);
    await Promise.allSettled(all.map((i) => i.decode()));
    if (d === frame?.contentDocument) onmissing?.(lost(d).length);
  }
  /** The document that has been taken care of, and what it was made of. */
  let known: Document | undefined;
  let made = '';
  let watch = 0;
  // The text of a message is there long before the last of its pictures, and some of them never come. Nothing tells when, but
  // it is soon.
  $effect(() => {
    const wanted = doc;
    const look = (): void => {
      const d = frame.contentDocument;
      // WebKit can have loaded all of it before anybody begins to wait.
      if (!d || (d === known && made === wanted)) return;
      if (d !== known && d.URL === 'about:srcdoc' && d.readyState !== 'loading') prepare(d);
      else watch = requestAnimationFrame(look);
    };
    watch = requestAnimationFrame(look);
    return () => cancelAnimationFrame(watch);
  });
  /** Everything is there. */
  function onload(): void {
    const d = frame.contentDocument;
    if (__DEMO__ && !d) {
      blind = true;
      height = guess();
    }
    if (!d?.body) return;
    if (d !== known) prepare(d);
    growths = 0;
    measure();
    onmissing?.(lost(d).length);
  }
  function prepare(d: Document): void {
    cancelAnimationFrame(watch);
    [known, made] = [d, doc];
    unmask(d);
    keepShapes(d);
    growths = 0;
    observer?.disconnect();
    observer = new ResizeObserver(measure);
    observer.observe(d.body);
    measure();
    // Not in WebKit: it never calls listeners of a document that may not run scripts. There the shell
    // reports clicks on links instead, and `onblur` below returns the keyboard.
    const open = (e: MouseEvent) => {
      const a = anchorOf(e);
      if (!a) return;
      e.preventDefault();
      // A second click opens nothing again, nor what has come under the pointer because of the first.
      if (e.button <= 1 && e.detail < 2) void followLink(a.getAttribute('href') ?? '');
    };
    d.addEventListener('click', open);
    d.addEventListener('auxclick', open);
    d.addEventListener('mouseover', (e) => { hovered = resolveLink(anchorOf(e)?.getAttribute('href') ?? '')?.url ?? ''; });
    d.addEventListener('mouseleave', () => (hovered = ''));
    // Whoever has come in with Tab still has the shortcuts. What a link or a quote is opened with stays theirs.
    d.addEventListener('keydown', (e) => {
      if (['Enter', ' ', 'Tab'].includes(e.key)) return;
      const { key, code, shiftKey, ctrlKey, altKey, metaKey, repeat, isComposing } = e;
      if (!frame.dispatchEvent(new KeyboardEvent('keydown', { key, code, shiftKey, ctrlKey, altKey, metaKey, repeat, isComposing, bubbles: true, cancelable: true }))) e.preventDefault();
    });
    // For the app, files dragged over this page are dragged over the frame. Whoever wants them says so there.
    for (const type of ['dragover', 'drop'] as const) d.addEventListener(type, (e) => {
      e.preventDefault();
      const data = e.dataTransfer;
      if (!data) return;
      data.dropEffect = 'none';
      const { left, top } = frame.getBoundingClientRect();
      if (data.types.includes('Files')) frame.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: data, clientX: left + e.clientX, clientY: top + e.clientY }));
    });
  }

  /** Tab is moving the focus right now. */
  let walking = false;
  /** A click into the message moves the keyboard into the frame. Bring it back, so that shortcuts keep working. Whoever comes with Tab wants the links in it, or to pass through. */
  function onblur(): void {
    if (walking || document.activeElement !== frame) return;
    setTimeout(() => { frame?.blur(); window.focus(); });
  }

  onMount(() => {
    frames.add(frame);
    return () => { frames.delete(frame); observer?.disconnect(); };
  });
</script>

<svelte:window {onblur} onkeydowncapture={(e) => { if (e.key === 'Tab') { walking = true; setTimeout(() => (walking = false)); } }} />

<iframe bind:this={frame} {title} srcdoc={doc} sandbox="allow-same-origin allow-popups" referrerpolicy="no-referrer" style="height:{height}px; color-scheme:{dark ? 'dark' : 'light'}" class={{ paper: app.dark && !plain }} {onload}></iframe>
{#if hovered}<div class="where ellipsis">{hovered}</div>{/if}

<style>
  /* The browser paints a frame opaque unless its scheme is that of the document in it, hence the one set above. */
  iframe { display: block; width: 100%; border: 0; background: transparent; }
  /* Designed mail expects white paper. In the dark theme it gets some, instead of being repainted badly. */
  .paper { box-sizing: content-box; width: calc(100% - 32px); padding: 16px; border-radius: var(--r-2); background: #fff; }
  .where {
    position: fixed; z-index: 70; inset-inline-start: 0; bottom: 0; max-width: min(720px, 80vw); padding: 3px 10px; border-radius: 0; border-start-end-radius: 8px; background: var(--raised);
    border: 1px solid var(--line); font-size: 12px; color: var(--text-2);
  }
</style>
