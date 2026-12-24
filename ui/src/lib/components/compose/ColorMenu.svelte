<script lang="ts" module>
  /** Readable on white. The dark theme shows lighter ones, here and in the text. */
  const TEXT = [['Red', '#d13438'], ['Orange', '#c05600'], ['Brown', '#946a00'], ['Green', '#2b8640'], ['Teal', '#0e8388'], ['Blue', '#2a72d4'], ['Purple', '#8d50cf'], ['Pink', '#c73d86'], ['Grey', '#6c7872']] as const;
  const MARKER = [['Yellow', '#fff3a3'], ['Orange', '#ffdcae'], ['Red', '#ffc9c6'], ['Pink', '#fbcbe6'], ['Purple', '#e2d3fb'], ['Blue', '#c8e0ff'], ['Teal', '#bdeceb'], ['Green', '#cdeec6'], ['Grey', '#e2e6e4']] as const;
</script>

<script lang="ts">
  import Icon from '../Icon.svelte';
  import Popover, { type Anchor } from '../Popover.svelte';
  import { roving } from './roving';

  type Kind = 'color' | 'highlight';
  /** An empty value is the usual colour. */
  let { kind, value, anchor, onpick, onclose }: { kind: Kind; value: string; anchor: Anchor; onpick: (kind: Kind, color: string) => void; onclose: () => void } = $props();
  const colors = $derived(kind === 'color' ? TEXT : MARKER);
  const probe = document.createElement('span').style;
  function choose(color: string): void { const k = kind; onclose(); onpick(k, color); }
  const same = (hex: string) => { probe.color = hex; return probe.color === value; };
</script>

<Popover {anchor} {onclose} label={kind === 'color' ? 'Text colour' : 'Highlight'}>
  <div class="colors" data-columns="5" {@attach roving}>
    {#each colors as [name, hex] (hex)}
      <button type="button" class={{ marker: kind === 'highlight' }} style="--c:{hex}" aria-label={name} title={name} aria-pressed={same(hex)} data-autofocus={same(hex) || undefined} onclick={() => choose(hex)}>{#if same(hex)}<Icon name="check" size={15} />{:else if kind === 'color'}<span aria-hidden="true">A</span>{/if}</button>
    {/each}
    <button type="button" class="none" aria-label="None" title="None" onclick={() => choose('')}><Icon name="close" size={15} /></button>
  </div>
</Popover>

<style>
  .colors { display: grid; grid-template-columns: repeat(5, 30px); gap: 6px; padding: 6px; }
  button { display: grid; place-items: center; width: 30px; height: 30px; border-radius: 8px; border: 1px solid var(--line); color: var(--c); font-weight: 700; }
  :global([data-theme='dark']) button { color: oklch(from var(--c) max(l, 0.73) c h); }
  button:hover { border-color: var(--text-3); }
  .colors .marker { background: var(--c); color: #16201b; }
  .colors .none { color: var(--text-3); }
</style>
