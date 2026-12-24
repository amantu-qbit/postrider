<script lang="ts">
  // Text with formatting, for messages and signatures. Toolbars work on `editor()` directly.
  import { Editor } from '$lib/util/editor';
  import { untrack } from 'svelte';

  interface Props {
    /** What is there at first. Later changes of the property are ignored: call `set`. */
    html: string;
    label: string;
    placeholder?: string;
    /** Something may have changed. Called for every key, so do little and read the text later. */
    onchange: () => void;
    /** Called with the editor when it is ready, and when the formatting at the cursor may have changed. */
    oncursor?: (editor: Editor) => void;
    /** Called before the editor goes away: the last chance to read the text. */
    onleave?: (editor: Editor) => void;
  }
  let { html, label, placeholder = '', onchange, oncursor, onleave }: Props = $props();

  let squire: Editor | undefined;
  let empty = $state(true);

  export const editor = (): Editor | undefined => squire;
  export const get = (): string => squire?.getHTML() ?? html;
  export const set = (next: string): void => { squire?.setHTML(next); look(); };
  export const focus = (): void => { squire?.focus(); };

  /** Only for the placeholder. Stops at the first word, so a long text costs no more than a short one. */
  function look(): void {
    const root = squire!.getRoot();
    if (placeholder === '') return;
    const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
    while (walk.nextNode()) {
      const n = walk.currentNode;
      if (n instanceof Text ? /[^\s\u200b]/.test(n.data) : /^(?:IMG|HR|TABLE|LI)$/.test(n.nodeName)) { empty = false; return; }
    }
    empty = true;
  }
  /** Untracked, because it would start again with every change of the property. */
  const start = (node: HTMLElement): (() => void) => untrack(() => {
    const e = (squire = new Editor(node));
    e.setHTML(html);
    look();
    e.addEventListener('input', () => { look(); onchange(); });
    for (const type of ['pathChange', 'select', 'cursor']) e.addEventListener(type, () => oncursor?.(e));
    oncursor?.(e);
    return () => { onleave?.(e); e.destroy(); squire = undefined; };
  });
</script>

<div class="rich selectable" data-placeholder={empty && placeholder !== '' ? placeholder : undefined} role="textbox" aria-multiline="true" aria-label={label} tabindex="0" spellcheck="true" {@attach start}></div>

<style>
  .rich { position: relative; min-height: 100%; outline: none; overflow-wrap: anywhere; line-height: 1.5; }
  .rich[data-placeholder]::before { content: attr(data-placeholder); position: absolute; color: var(--text-3); pointer-events: none; }
  /* As other mail programs show it, so that nobody is surprised by what arrives. */
  .rich :global(:where(div, ul, ol, blockquote, pre, h1, h2, h3, h4, h5, h6)) { margin: 0; }
  .rich :global(:where(p)) { margin: 1em 0; }
  .rich :global(:where(p:first-child)) { margin-top: 0; }
  .rich :global(:where(ul, ol)) { padding-left: 28px; }
  .rich :global(:where([dir='rtl'] ul, [dir='rtl'] ol, li:dir(rtl))) { padding-left: 0; }
  .rich :global(:where(ul)) { list-style: disc; }
  .rich :global(:where(ol)) { list-style: decimal; }
  .rich :global(:where(h1)) { font-size: 1.6em; } .rich :global(:where(h2)) { font-size: 1.35em; } .rich :global(:where(h3)) { font-size: 1.15em; }
  .rich :global(:where(h1, h2, h3, h4, h5, h6, th)) { font-weight: 650; }
  .rich :global(:where(a)) { color: var(--accent); text-decoration: underline; cursor: text; }
  .rich :global(:where(td, th)) { padding: 2px 6px; vertical-align: top; }
  .rich :global(blockquote) { margin: 4px 0; padding-left: 12px; border-left: 2px solid var(--line-2); color: var(--text-2); }
  .rich :global(:where(pre, code)) { font-family: var(--mono); font-size: 0.93em; }
  .rich :global(:where(code)) { padding: 1px 4px; border-radius: 4px; background: var(--sunken); }
  .rich :global(pre) { padding: 8px 10px; border-radius: var(--r-1); background: var(--sunken); white-space: pre-wrap; }
  .rich :global(pre code) { padding: 0; }
  .rich :global(img) { max-width: 100%; height: auto; vertical-align: bottom; outline-offset: 0; }
  /* A picture on the web, which is not loaded while writing. */
  .rich :global(img[data-src]) { box-sizing: border-box; width: 120px; max-width: 100%; height: 56px; border: 1px dashed var(--line-2); border-radius: var(--r-1); background: var(--sunken); }
  /* Colours are chosen for white paper. The dark theme shows a lighter counterpart, and the text itself stays as it is. */
  :global([data-theme='dark']) .rich :global(:where([style*='color'], font[color])) { -webkit-text-fill-color: oklch(from currentcolor max(l, 0.73) c h); }
  /* What brings its own background is paper, with everything on it. */
  :global([data-theme='dark']) .rich :global(:is([style*='background-color'], [bgcolor])) {
    --text: #16201b; --text-2: #51605a; --accent: #0e6b4f; --line-2: #c9d3ce; --sunken: #e7ecea; color: var(--text); -webkit-text-fill-color: currentcolor;
  }
  :global([data-theme='dark']) .rich :global(:is([style*='background-color'], [bgcolor]) *) { -webkit-text-fill-color: currentcolor; }
  .rich :global(.squire-resize-handle) { border-radius: 2px; background: var(--accent) !important; border-color: var(--surface) !important; }
</style>
