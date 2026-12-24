<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // One page of the setup. The keyboard goes to its first field, or to the heading where there is something to read first.
  import IconButton from '$lib/components/IconButton.svelte';
  import type { Snippet } from 'svelte';

  interface Props {
    title: string;
    /** What this page is about, in a sentence or two. */
    lead?: string | null;
    /** `null` where there is no way back. */
    onback?: (() => void) | null;
    /** When this changes, the page counts as a new one for the keyboard. */
    part?: string;
    /** A form that may be filled in already: the keyboard goes to the first line that is empty, if there is one. */
    form?: boolean;
    /** Above the heading. */
    mark?: Snippet;
    children: Snippet;
  }
  let { title, lead = null, onback = null, part = '', form = false, mark, children }: Props = $props();

  function arrive(node: HTMLElement): void {
    void part;
    node.closest('.scroll')?.scrollTo(0, 0);
    const empty = form ? [...node.querySelectorAll<HTMLInputElement>('input.field[type="text"]:not(:disabled)')].find((f) => f.value === '') : undefined;
    (empty ?? node.querySelector<HTMLElement>('[autofocus]:not(:disabled)') ?? node.querySelector('h1'))?.focus();
  }
</script>

<div class="step" {@attach arrive}>
  {#if onback}<div class="back"><IconButton icon="back" label={t('common.back')} keys="Esc" onclick={onback} /></div>{/if}
  {@render mark?.()}
  <header>
    <h1 tabindex="-1">{title}</h1>
    {#if lead}<p>{lead}</p>{/if}
  </header>
  {@render children()}
</div>

<style>
  .step { display: grid; gap: 18px; }
  .back { margin-block: -8px; margin-inline: -8px 0; }
  header { display: grid; gap: 8px; }
  h1 { font-size: 22px; font-weight: 600; letter-spacing: -0.012em; line-height: 1.25; overflow-wrap: anywhere; }
  /* It is only focused so that a screen reader starts here. There is nothing to press. */
  h1:focus-visible { outline: none; }
  p { color: var(--text-2); line-height: 1.55; overflow-wrap: anywhere; }
  .step :global(.notice) { margin: 0; padding-block: 10px; }
  .step :global(.notice:not(:has(.actions))) { padding-inline-end: 14px; }
  /* Two actions leave no room for the text next to them. Below it, they begin where it does. */
  .step :global(.notice .actions:has(> :nth-child(2))) { flex-basis: 100%; margin-inline-start: 20px; }
</style>
