<script lang="ts">
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import { rpc, type Identity, type Key } from '$lib/ipc/client';
  import { LASTING } from '$lib/util/keys';
  import { untrack } from 'svelte';

  interface Props {
    /** Addresses that have no key yet. */
    identities: readonly Identity[];
    onclose: () => void;
    oncreate: (k: Key) => void;
    /** For someone who has a key already. */
    onimport: () => void;
  }
  let { identities, onclose, oncreate, onimport }: Props = $props();
  let who = $state(untrack(() => identities[0]?.id ?? 0));
  let days = $state<number>(0);
</script>

<FormDialog title="Create a key" confirm="Create" dirty={false} onsubmit={async () => oncreate(await rpc('keys.generate', { identity_id: who, expires_days: days || null }))} {onclose}>
  <p>With a key you can sign your mail, and others can write to you so that only you can read it. The private part stays on this device; the public part goes along with your mail.</p>
  <SelectField label="For" value={who} options={identities.map((i) => ({ value: i.id, label: i.name ? `${i.name} <${i.email}>` : i.email }))} onchange={(v) => (who = v)} />
  <SelectField label="Valid" value={days} options={LASTING}
    hint={days ? 'You can extend it before it ends, and also afterwards.' : 'Right for most people.'} onchange={(v) => (days = v)} />
  <p>Do you use a key with this address already, in another program or on another computer? <button type="button" class="inline-link" onclick={onimport}>Import it</button> instead. With two keys, you could read some messages only here and others only there.</p>
</FormDialog>

<style>
  p { color: var(--text-2); }
</style>
