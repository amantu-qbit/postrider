<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Everything that changes how the text looks. What does not fit into the line goes into a menu.
  import { showKeys } from '$lib/state/keys';
  import { floating } from '$lib/state/ui.svelte';
  import type { Editor, Formats } from '$lib/util/editor';
  import { firstFont, fontName, FONTS, sizeName, SIZES } from '$lib/util/fonts';
  import IconButton from '../IconButton.svelte';
  import type { IconName } from '../icons.gen';
  import type { MenuItem } from '../Menu.svelte';
  import { roving } from './roving';

  type Colored = 'color' | 'highlight';
  /** `coloring`: which kind of colour is being chosen right now. */
  let { editor, formats, coloring, oncolor }: { editor: Editor; formats: Formats; coloring: Colored | undefined; oncolor: (kind: Colored, at: Element) => void } = $props();

  /** `open` is for those that show choices and do nothing by themselves: whether these are on screen. */
  interface Tool { icon: IconName; label: string; keys?: string; on?: boolean; open?: boolean; popup?: 'dialog'; run: (at: Element) => void }
  const BUTTON = 31;
  const GAP = 13;

  let width = $state(0);
  let bar = $state.raw<HTMLDivElement>();

  /** After a command, writing goes on where it was. */
  const then = (work: () => void) => () => { work(); editor.focus(); };
  const menu = (label: string, items: MenuItem[]) => (at: Element) => floating.openMenu(at, label, items);
  const listed = (label: string): boolean => floating.menu?.label === label && !!bar?.contains(floating.menu.anchor as Node);

  const fonts = $derived(FONTS.map(([name, stack]): MenuItem => ({ label: fontName(name), chosen: firstFont(stack) === formats.font, run: then(() => editor.font(stack)) })));
  const sizes = $derived(SIZES.map(([name, px]): MenuItem => ({ label: sizeName(name), chosen: formats.size === px, run: then(() => editor.size(px)) })));
  const aligns = $derived(([[t('compose.alignLeft'), 'left', 'l'], [t('compose.alignCentre'), 'center', 'e'], [t('compose.alignRight'), 'right', 'r']] as const).map(([label, to, key]): MenuItem => ({ label, chosen: formats.align === to, keys: showKeys(`Mod+Shift+${key}`), run: () => editor.align(to) })));

  const groups = $derived<Tool[][]>([
    [
      { icon: 'undo', label: t('common.undo'), keys: 'Mod+z', run: then(() => editor.undo()) },
      { icon: 'redo', label: t('action.redo'), keys: 'Mod+y', run: then(() => editor.redo()) },
    ],
    [
      { icon: 'bold', label: t('action.bold'), keys: 'Mod+b', on: formats.bold, run: then(() => editor.toggle('B')) },
      { icon: 'italic', label: t('action.italic'), keys: 'Mod+i', on: formats.italic, run: then(() => editor.toggle('I')) },
      { icon: 'underline', label: t('action.underline'), keys: 'Mod+u', on: formats.underline, run: then(() => editor.toggle('U')) },
      { icon: 'strike', label: t('action.strikethrough'), keys: 'Mod+Shift+x', on: formats.strike, run: then(() => editor.toggle('S')) },
    ],
    [
      { icon: 'ul', label: t('action.bulletedList'), keys: 'Mod+Shift+8', on: formats.list === 'UL', run: () => editor.list('UL') },
      { icon: 'ol', label: t('action.numberedList'), keys: 'Mod+Shift+7', on: formats.list === 'OL', run: () => editor.list('OL') },
    ],
    [
      { icon: 'type', label: t('compose.font'), open: listed(t('compose.font')), on: formats.font !== '', run: menu(t('compose.font'), fonts) },
      { icon: 'textsize', label: t('compose.size'), open: listed(t('compose.size')), on: formats.size !== '', run: menu(t('compose.size'), sizes) },
      { icon: 'color', label: t('action.textColour'), keys: 'Mod+Shift+t', open: coloring === 'color', popup: 'dialog', on: formats.color !== '', run: (at) => oncolor('color', at) },
      { icon: 'highlighter', label: t('action.highlight'), keys: 'Mod+Shift+h', open: coloring === 'highlight', popup: 'dialog', on: formats.highlight !== '', run: (at) => oncolor('highlight', at) },
    ],
    [
      { icon: 'quote', label: t('action.quote'), keys: 'Mod+Shift+9', on: formats.quote, run: () => editor.quote() },
      { icon: 'outdent', label: t('action.indentLess'), keys: 'Mod+[', run: () => editor.shift(-1) },
      { icon: 'indent', label: t('action.indentMore'), keys: 'Mod+]', run: () => editor.shift(1) },
      { icon: formats.align === 'center' ? 'aligncenter' : formats.align === 'right' ? 'alignright' : 'alignleft', label: t('compose.align'), open: listed(t('compose.align')), on: formats.align !== 'left', run: menu(t('compose.align'), aligns) },
      { icon: 'codeblock', label: t('action.code'), keys: 'Mod+e', on: formats.code, run: then(() => editor.toggleCode()) },
    ],
    [{ icon: 'clear', label: t('action.removeFormatting'), keys: 'Mod+\\', run: then(() => editor.plain()) }],
  ]);
  const wide = (group: Tool[]) => group.length * BUTTON + GAP;
  /** How many groups fit. If not all do, the button for the rest needs its place as well. */
  const fits = $derived.by(() => {
    if (width === 0 || groups.reduce((n, g) => n + wide(g), 0) - GAP <= width) return groups.length;
    let left = width - BUTTON - GAP;
    let n = 0;
    while (n < groups.length && (left -= wide(groups[n]!)) >= 0) n++;
    return n;
  });
  function rest(e: MouseEvent & { currentTarget: HTMLElement }): void {
    const at = e.currentTarget;
    const items = groups.slice(fits).flatMap((g, i): MenuItem[] => [
      ...(i > 0 ? ['separator' as const] : []),
      // A menu cannot hold another one, so the choices of some tools open in its place.
      ...g.map((x): MenuItem => {
        const opens = x.open !== undefined;
        return { label: opens ? `${x.label}…` : x.label, icon: x.icon, checked: opens ? undefined : x.on, keys: x.keys && showKeys(x.keys), run: () => { if (opens) setTimeout(() => x.run(at)); else x.run(at); } };
      }),
    ]);
    floating.openMenu(at, t('compose.moreFormatting'), items);
  }
</script>

<!-- A press on a button must not take the selection out of the text. -->
<div bind:this={bar} bind:clientWidth={width} class="bar" role="toolbar" tabindex="-1" aria-label={t('compose.formatting')} onmousedown={(e) => e.preventDefault()} {@attach roving}>
  {#each groups.slice(0, fits) as group, i (i)}
    {#if i > 0}<span class="sep"></span>{/if}
    {#each group as x (x.icon)}
      <IconButton small icon={x.icon} label={x.label} keys={x.keys && showKeys(x.keys)} pressed={x.open === undefined ? x.on : x.on || undefined} expanded={x.open} popup={x.popup} onclick={(e) => x.run(e.currentTarget)} />
    {/each}
  {/each}
  {#if fits < groups.length}
    {#if fits > 0}<span class="sep"></span>{/if}
    <IconButton small icon="dots" label={t('compose.moreFormatting')} expanded={listed(t('compose.moreFormatting'))} onclick={rest} />
  {/if}
</div>

<style>
  .bar { display: flex; align-items: center; gap: 1px; height: 38px; padding: 0; overflow: hidden; }
  .bar:focus-visible { outline: none; }
  .sep { flex: none; width: 1px; height: 18px; margin: 0 5.5px; background: var(--line); }
</style>
