<script lang="ts">
  // Who can open the mail on this device, and what happens while nobody does.
  import Radios from '$lib/components/form/Radios.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import { app } from '$lib/state/app.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import { plural } from '$lib/util/format';
  import PassphraseDialog from './PassphraseDialog.svelte';

  const s = $derived(app.settings);
  let dialog = $state<'set' | 'change' | 'remove' | null>(null);

  const times = [1, 5, 15, 30, 60, 240];
  const minutes = $derived(times.includes(s.auto_lock_minutes) || s.auto_lock_minutes === 0 ? times : [...times, s.auto_lock_minutes].sort((a, b) => a - b));
  const span = (m: number) => (m % 60 === 0 ? plural(m / 60, 'hour') : plural(m, 'minute'));
</script>

<Section title="Passphrase and locking" text="Everything Postrider keeps on this device is encrypted: mail, attachments, passwords and keys. Without a passphrase, the key to it is in the keychain of this computer. With one, only the passphrase opens it. Attachments that you save elsewhere are not encrypted.">
  {#snippet actions()}{#if app.passphrase}<button type="button" class="btn" onclick={() => attempt(app.lock())}>Lock now</button>{/if}{/snippet}
  <Setting group label="Passphrase" hint={app.passphrase ? 'Set. Nobody can recover it if you forget it.' : 'Not set. Whoever can use your user account on this computer can open your mail.'}>
    {#snippet children(id)}
      {#if app.passphrase}
        <button type="button" class="btn" aria-describedby={id} onclick={() => (dialog = 'change')}>Change</button>
        <button type="button" class="btn" aria-describedby={id} onclick={() => (dialog = 'remove')}>Remove</button>
      {:else}
        <button type="button" class="btn" aria-describedby={id} onclick={() => (dialog = 'set')}>Set a passphrase</button>
      {/if}
    {/snippet}
  </Setting>
  <Setting label="Lock automatically" hint={app.passphrase ? `When nobody has used the keyboard or mouse for this long${app.platform === 'windows' ? '' : ', and as soon as the screen is locked'}.` : 'Needs a passphrase. Without one there is nothing to unlock with.'}>
    {#snippet children(id)}
      <Select {id} value={app.passphrase ? s.auto_lock_minutes : 0} disabled={!app.passphrase} options={[{ value: 0, label: 'Never' }, ...minutes.map((m) => ({ value: m, label: `After ${span(m)}` }))]}
        onchange={(auto_lock_minutes) => attempt(app.save({ auto_lock_minutes }))} />
    {/snippet}
  </Setting>
  {#if app.passphrase}
    <Setting group wide label="While it is locked" hint="Either way, no mail can be read, attachments that you opened are deleted, and notifications do not say who wrote or what.">
      {#snippet children(id)}
        <Radios labelledby={id} value={s.while_locked} options={[
          { value: 'keep_working', label: 'Go on working in the background', hint: 'New mail arrives and is announced, scheduled messages are sent, and snoozed ones come back. The key stays in the memory of this computer for that.' },
          { value: 'disconnect', label: 'Stop and close everything', hint: 'The key is wiped from the memory of this computer, so that nobody can take it from there. No mail arrives, and scheduled messages wait until you unlock.' },
        ]} onchange={(while_locked) => attempt(app.save({ while_locked }))} />
      {/snippet}
    </Setting>
  {/if}
</Section>

{#if dialog}<PassphraseDialog mode={dialog} onclose={() => (dialog = null)} />{/if}
