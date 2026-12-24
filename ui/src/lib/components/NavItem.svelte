<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Target } from '$lib/ipc/client';
  import { dragged } from '$lib/state/actions.svelte';
  import { count as format } from '$lib/util/format';
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons.gen';

  interface Props {
    label: string;
    icon: IconName;
    color?: string | null;
    /** Fill the icon with the colour instead of only drawing it. */
    fill?: boolean;
    href: string;
    current: boolean;
    count?: number;
    strong?: boolean;
    narrow: boolean;
    depth?: number;
    /** `undefined` when there is nothing to unfold. */
    folded?: boolean;
    onfold?: () => void;
    onopen: () => void;
    onmenu?: (e: MouseEvent) => void;
    /** Called with the conversations dropped here. Leave out where dropping makes no sense. */
    ondropmail?: (mail: Target) => void;
    /** The account it belongs to. Mail from others cannot be dropped there. */
    account?: number | null;
    children?: Snippet;
  }
  let { label, icon, color, fill = !!color, href, current, count = 0, strong = false, narrow, depth = 0, folded, onfold, onopen, onmenu, ondropmail, account = null, children }: Props = $props();

  let over = $state(false);
</script>

<div class={['item', { current, strong: strong && count > 0, narrow, over }]} style="--depth:{narrow ? 0 : depth}" role="none">
  {#if folded !== undefined && !narrow}
    <button type="button" class="fold" aria-label={folded ? t('nav.unfoldLabel', { label }) : t('nav.foldLabel', { label })} aria-expanded={!folded} onclick={onfold}><Icon name={folded ? 'right' : 'down'} size={14} /></button>
  {/if}
  <a {href} draggable="false" title={narrow ? label : undefined} aria-current={current ? 'page' : undefined}
    onclick={(e) => { if (e.metaKey || e.ctrlKey) return; e.preventDefault(); onopen(); }}
    oncontextmenu={(e) => { e.preventDefault(); onmenu?.(e); }}
    ondragover={(e) => { if (ondropmail && dragged.over(e, account)) { e.preventDefault(); over = true; } }}
    ondragleave={(e) => { if (dragged.left(e)) over = false; }}
    ondrop={(e) => { over = false; if (ondropmail && dragged.over(e, account) && dragged.target) { e.preventDefault(); ondropmail(dragged.target); } }}>
    <span class="icon" style={color ? `color:${color}` : undefined}><Icon name={icon} size={18} {fill} /></span>
    {#if narrow}
      <span class="visually-hidden">{label}{count ? `, ${count}` : ''}</span>
      {#if strong && count > 0}<span class="dot"></span>{/if}
    {:else}
      <span class="label ellipsis">{label}</span>
      {#if count > 0}<span class="count num">{format(count)}</span>{/if}
    {/if}
  </a>
  {@render children?.()}
</div>

<style>
  .item { position: relative; display: flex; align-items: center; }
  a {
    position: relative; flex: 1; min-width: 0; display: flex; align-items: center; gap: 12px; height: 32px; margin-inline-start: 10px; padding-block: 0; padding-inline: calc(14px + var(--depth) * 14px) 10px;
    border-radius: var(--r-1); color: var(--text-2); text-decoration: none; transition: background-color 0.1s var(--ease);
  }
  a:hover { background: var(--hover); color: var(--text); }
  .current a, .current a:hover { background: var(--soft); color: var(--on-soft); font-weight: 600; }
  .strong a { color: var(--text); font-weight: 600; }
  .strong.current a { color: var(--on-soft); }
  .over a { background: var(--fill); color: var(--on-fill); }
  a:focus-visible { outline-offset: -2px; }
  .label { flex: 1; }
  .count { font-size: 12px; }
  .icon { display: grid; }
  .over .icon { color: inherit !important; }
  .fold { position: absolute; z-index: 1; inset-inline-start: calc(10px + var(--depth) * 14px); display: grid; place-items: center; width: 14px; height: 20px; border-radius: 4px; color: var(--text-3); }
  .fold:hover { background: var(--press); }
  /* There is no more room between the edge of the row and the sign, but it is easier to hit than it looks. */
  .fold::before { content: ''; position: absolute; inset-block: -6px; inset-inline: -6px 0; }
  .narrow a { flex: none; justify-content: center; width: 44px; height: 36px; margin: 0 12px; padding: 0; border-radius: var(--r-2); }
  .dot { position: absolute; top: 7px; inset-inline-end: 9px; width: 8px; height: 8px; border: 2px solid var(--bg); border-radius: 50%; background: var(--danger); box-sizing: content-box; }
</style>
