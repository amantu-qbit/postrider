<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import { dialogs } from '$lib/state/ui.svelte';
  import { modal } from '$lib/util/focus';

  let text = $state('');
  const q = $derived(dialogs.current);
  $effect(() => { text = q?.input?.value ?? ''; });
  /** Selecting text and letting go outside is not a click outside. */
  let outside = false;
</script>

{#if q}
  {#key q}
    <dialog {@attach modal} aria-labelledby="dialog-title" oncancel={(e) => { e.preventDefault(); q.resolve(null); }}
      onkeydown={(e) => e.stopPropagation()} onpointerdown={(e) => (outside = e.target === e.currentTarget)} onclick={(e) => { if (outside && e.target === e.currentTarget) q.resolve(null); }}>
      <form method="dialog" onsubmit={(e) => { e.preventDefault(); q.resolve(text); }}>
        <h2 id="dialog-title">{q.title}</h2>
        {#if q.text}<p class="selectable">{q.text}</p>{/if}
        {#if q.input}
          <!-- svelte-ignore a11y_autofocus -->
          <label><span>{q.input.label}</span><input class="field" bind:value={text} placeholder={q.input.placeholder} autofocus required /></label>
        {/if}
        <div class="buttons">
          {#if q.cancel !== null}<button type="button" class="btn quiet" onclick={() => q.resolve(null)}>{q.cancel ?? t('common.cancel')}</button>{/if}
          <button type="submit" class={['btn primary', { danger: q.danger }]}>{q.confirm}</button>
        </div>
      </form>
    </dialog>
  {/key}
{/if}

<style>
  dialog {
    width: min(440px, calc(100vw - 32px)); padding: 0; border: 1px solid var(--line); border-radius: var(--r-3); background: var(--raised);
    color: var(--text); box-shadow: var(--shadow-3);
  }
  dialog::backdrop { background: var(--scrim); }
  form { display: grid; grid-template-columns: minmax(0, 1fr); gap: 14px; padding: 24px; }
  h2 { font-size: 18px; font-weight: 600; line-height: 1.3; overflow-wrap: anywhere; }
  p { color: var(--text-2); white-space: pre-line; overflow-wrap: anywhere; }
  label { display: grid; gap: 6px; }
  label span { font-size: 12.5px; color: var(--text-2); }
  .buttons { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; margin-top: 6px; }
  /* One can have the name of a site in it, and those can be long. */
  .btn { max-width: 100%; padding-block: 6px; white-space: normal; overflow-wrap: anywhere; }
</style>
