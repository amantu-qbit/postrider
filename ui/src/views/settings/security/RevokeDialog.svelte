<script lang="ts">
  // The end of one of the user's own keys. Unlike a deleted one it still opens older mail, and others can be told.
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import { rpc, type Key, type RevokeReason } from '$lib/ipc/client';

  /** `signs`: the addresses that sign with it. */
  let { key: k, signs, onclose, onrevoke }: { key: Key; signs: readonly string[]; onclose: () => void; onrevoke: (k: Key) => Promise<void> } = $props();
  let reason = $state<RevokeReason>('compromised');
  const reasons: { value: RevokeReason; label: string }[] = [
    { value: 'compromised', label: 'Somebody else may have it' },
    { value: 'replaced', label: 'I use another key instead' },
    { value: 'retired', label: 'I do not need it any more' },
  ];
</script>

<FormDialog title="Revoke this key?" confirm="Revoke for good" danger dirty={reason !== 'compromised'} {onclose}
  onsubmit={async () => onrevoke(await rpc('keys.revoke', { fingerprint: k.fingerprint, reason }))}>
  <p>Nobody who hears of it encrypts mail with this key any more. That cannot be taken back. You can still open older mail with it.</p>
  {#if signs.length}<p>Mail from {signs.join(' and ')} is no longer signed until there is a new key.</p>{/if}
  <SelectField label="Why" value={reason} options={reasons} onchange={(v) => (reason = v)}
    hint={reason === 'compromised' ? 'Others see this. What was signed with the key then counts for nothing, not even older mail.' : 'Others see this. What you have signed so far remains valid.'} />
</FormDialog>

<style>
  p { color: var(--text-2); overflow-wrap: anywhere; }
</style>
