<script lang="ts">
  // How long one of the user's own keys is good. It can be extended at any time, also when it is over already.
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import { rpc, type Key } from '$lib/ipc/client';
  import { day } from '$lib/util/format';
  import { LASTING } from '$lib/util/keys';
  import { untrack } from 'svelte';

  let { key: k, onclose, onchange }: { key: Key; onclose: () => void; onchange: (k: Key) => Promise<void> } = $props();
  const first = untrack(() => (k.expires === null ? 0 : 730));
  let days = $state<number>(first);
  const until = $derived(days ? Math.floor(Date.now() / 1000) + days * 86_400 : null);
</script>

<FormDialog title="How long is this key good?" confirm="Save" dirty={days !== first} disabled={until === null && k.expires === null} {onclose}
  onsubmit={async () => onchange(await rpc('keys.set_expiry', { fingerprint: k.fingerprint, expires: until }))}>
  <p>{k.expires === null ? 'So far it has no end.' : k.expires * 1000 < Date.now() ? `It was good until ${day(k.expires)}.` : `So far it is good until ${day(k.expires)}.`}</p>
  <SelectField label="From today on" value={days} options={LASTING} hint={until === null ? null : `Until ${day(until)}. After that nobody can encrypt mail to you with it, but you can extend it again.`} onchange={(v) => (days = v)} />
  <p>Others learn of it with the next mail that you send them.</p>
</FormDialog>

<style>
  p { color: var(--text-2); }
</style>
