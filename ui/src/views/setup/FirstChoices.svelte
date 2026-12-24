<script lang="ts">
  // The end of the first start: a few choices that matter, all with an answer already.
  import Choices from '$lib/components/form/Choices.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import NewPassphrase from '$lib/components/NewPassphrase.svelte';
  import type { Settings } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import type { Setup } from '$lib/state/setup.svelte';
  import { attempt, toasts } from '$lib/state/ui.svelte';
  import { tick } from 'svelte';
  import Step from './Step.svelte';

  let { setup }: { setup: Setup } = $props();

  const s = $derived(app.settings);
  const set = (patch: Partial<Settings>) => attempt(app.save(patch));
  const form = $props.id();

  let choosing = $state(false);
  let busy = $state(false);
  let line: HTMLElement;
  /** The passphrase is being set on the way to the inbox. */
  let leaving = false;

  function open(e: SubmitEvent): void {
    e.preventDefault();
    if (busy) return;
    if (![...line.querySelectorAll('input')].some((f) => f.value !== '')) return setup.finish();
    // Whoever has typed a passphrase believes in it. It is set first, or else its form says what is wrong.
    leaving = true;
    line.querySelector('form')!.requestSubmit();
    leaving = false;
    void tick().then(() => line.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus());
  }
  async function protect(passphrase: string): Promise<void> {
    const next = leaving ? () => setup.finish() : close;
    busy = true;
    try {
      await app.setPassphrase(null, passphrase);
      await next();
    } catch (e) {
      toasts.error(e);
    }
    busy = false;
  }
  /** The keyboard goes back to where it came from, or to what has taken its place. */
  async function close(): Promise<void> {
    choosing = false;
    await tick();
    line.querySelector<HTMLElement>('button, [tabindex]')?.focus();
  }
  function enter(node: HTMLElement): () => void {
    node.querySelector('input')?.focus();
    node.scrollIntoView({ block: 'nearest' });
    const escape = (e: KeyboardEvent) => { if (e.key === 'Escape' && !busy) void close(); };
    node.addEventListener('keydown', escape);
    return () => node.removeEventListener('keydown', escape);
  }
</script>

<Step title="A few choices" lead="They are good as they are, and you can change them in the settings at any time.">
  <form id={form} onsubmit={open}>
    <div class="choice">
      <span class="label" id="{form}-images">Pictures from the web</span>
      <small>Loading them tells the sender that you read the message, when, and roughly where.</small>
      <Choices labelledby="{form}-images" value={s.load_remote_images} options={[{ value: 'ask', label: 'When I ask' }, { value: 'contacts', label: 'From people I know' }, { value: 'always', label: 'Always' }]} onchange={(load_remote_images) => set({ load_remote_images })} />
    </div>
    <div class="choice">
      <span class="label" id="{form}-notifications">Notifications</span>
      <small>Primary is mail from people, without newsletters and automatic messages.</small>
      <Choices labelledby="{form}-notifications" value={s.notifications} options={[{ value: 'all', label: 'All new mail' }, { value: 'primary', label: 'New mail in Primary' }, { value: 'off', label: 'Nothing' }]} onchange={(notifications) => set({ notifications })} />
    </div>
    <div class="choice">
      <span class="label" id="{form}-theme">Theme</span>
      <Choices labelledby="{form}-theme" value={s.theme} options={[{ value: 'system', label: 'System', icon: 'monitor' }, { value: 'light', label: 'Light', icon: 'sun' }, { value: 'dark', label: 'Dark', icon: 'moon' }]} onchange={(theme) => set({ theme })} />
    </div>
  </form>

  <div class="choice" bind:this={line}>
    <span class="label">Passphrase</span>
    {#if app.passphrase}
      <p class="set" tabindex="-1"><Icon name="check" size={16} />A passphrase protects your mail. Postrider asks for it when it starts.</p>
    {:else}
      <small>Your mail is encrypted on this computer, and the system keeps the key. Whoever can use your account on this computer can read the mail. With a passphrase they cannot, but you enter it at every start, and nobody can recover it if you forget it.</small>
      {#if choosing}
        <div class="passphrase" {@attach enter}>
          <NewPassphrase confirm={busy ? 'One moment…' : 'Set the passphrase'} {busy} onchoose={protect} />
          <button type="button" class="btn quiet" disabled={busy} onclick={close}>Cancel</button>
        </div>
      {:else}<div><button type="button" class="btn" onclick={() => (choosing = true)}>Set a passphrase</button></div>{/if}
    {/if}
  </div>

  <div><button class="btn primary" {form} disabled={busy}>Open the inbox</button></div>
</Step>

<style>
  form { display: grid; gap: 22px; }
  .choice { display: grid; justify-items: start; gap: 4px; scroll-margin: 16px; }
  form + .choice { margin-top: 4px; }
  .choice :global([role='radiogroup']), .choice > div { margin-top: 5px; }
  .label { font-weight: 550; }
  small { font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .passphrase { display: grid; gap: 8px; width: 100%; scroll-margin: 24px; padding: 14px; border: 1px solid var(--line); border-radius: var(--r-2); }
  .set { display: flex; align-items: center; gap: 8px; margin-top: 2px; color: var(--ok); }
</style>
