<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // Fields that are saved together. What went wrong and the buttons are below them.
  import { RpcError } from '$lib/ipc/client';
  import { toasts } from '$lib/state/ui.svelte';
  import { reveal } from '$lib/util/focus';
  import { onDestroy, tick, type Snippet } from 'svelte';
  import Failure from './Failure.svelte';

  interface Props {
    /** What the form is called. */
    label: string;
    /** What the button does, as a verb. */
    confirm: string;
    danger?: boolean;
    disabled?: boolean;
    /** What was entered is on its way. The form can be left without a question then. */
    busy?: boolean;
    /** Answers `false` if a field needs attention first. What it throws is shown. */
    onsubmit: () => Promise<boolean | void>;
    ondone: () => void;
    oncancel: () => void;
    children: Snippet;
    /** Next to the buttons, for something else that can be done. */
    extra?: Snippet;
  }
  let { label, confirm, danger = false, disabled = false, busy = $bindable(false), onsubmit, ondone, oncancel, children, extra }: Props = $props();

  let form: HTMLFormElement;
  /** Nothing typed while it is being saved could make it into what is saved. An editor for formatted text knows no `disabled`. */
  const still = (node: HTMLElement) => { for (const e of node.querySelectorAll<HTMLElement>('[contenteditable]')) e.inert = busy; };
  let error = $state.raw<RpcError | null>(null);
  /** Nobody has to wait for a slow server: the form can be left meanwhile, and a toast tells if it failed. */
  let gone = false;
  onDestroy(() => (gone = true));

  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (busy || disabled) return;
    const at = document.activeElement;
    // Once it is left, there may be nothing any more that its name was made of.
    const name = label;
    busy = true;
    error = null;
    let done = false;
    try {
      done = (await onsubmit()) !== false;
    } catch (x) {
      error = RpcError.from(x);
      if (gone) toasts.error({ ...error, message: t('app.nameDidNotWorkMessage', { name, message: engine(error.message) }) });
    }
    if (gone) return;
    busy = false;
    if (done) return ondone();
    // Something is wrong: go to the field that says what. What has come up instead of the fields may have
    // taken the focus. It keeps it, or the next Return would press a button that means something else now.
    await tick();
    const field = form?.querySelector<HTMLElement>('[aria-invalid=true]');
    if (field) field.focus();
    else if (document.activeElement === document.body && at instanceof HTMLElement) at.focus();
    const wrong = field ?? form?.querySelector(':scope > .notice');
    if (wrong) reveal(wrong);
  }
</script>

<form bind:this={form} aria-label={label} novalidate onsubmit={submit}>
  <fieldset disabled={busy} {@attach still}>{@render children()}</fieldset>
  <Failure {error} />
  <div class="buttons">
    {#if extra}<span class="extra">{@render extra()}</span>{/if}
    <button type="button" class="btn quiet" onclick={oncancel}>{t('common.cancel')}</button>
    <!-- Not with the second half of a double click: by then the button may mean something else. -->
    <button type="submit" class={['btn primary', { danger }]} {disabled} aria-busy={busy} onclick={(e) => { if (e.detail > 1) e.preventDefault(); }}>{busy ? t('common.oneMoment') : confirm}</button>
  </div>
</form>

<style>
  form { display: grid; gap: 14px; }
  fieldset { display: grid; gap: 14px; min-width: 0; margin: 0; padding: 0; border: 0; }
  form > :global(.notice) { margin: 0; }
  .buttons { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 8px; margin-top: 6px; }
  .extra { margin-inline-end: auto; }
</style>
