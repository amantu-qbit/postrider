<script lang="ts">
  // An address to send from, with everything that goes out with it.
  import Field from '$lib/components/form/Field.svelte';
  import FormDialog from '$lib/components/form/FormDialog.svelte';
  import LoadError from '$lib/components/form/LoadError.svelte';
  import RichField from '$lib/components/form/RichField.svelte';
  import SelectField from '$lib/components/form/SelectField.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import { rpc, type Account, type CryptoScheme, type Identity, type Key } from '$lib/ipc/client';
  import { loaded } from '$lib/state/loaded.svelte';
  import { router } from '$lib/state/router.svelte';
  import { isAddress } from '$lib/util/address';
  import { day } from '$lib/util/format';
  import { groups, usable } from '$lib/util/keys';
  import { untrack } from 'svelte';

  /** `null` for a new one. */
  let { account, identity, onclose }: { account: Account; identity: Identity | null; onclose: () => void } = $props();

  const old = untrack(() => identity);
  const first = untrack(() => account.identities.find((i) => i.is_default) ?? account.identities[0]);
  let name = $state(old?.name ?? first?.name ?? '');
  let email = $state(old?.email ?? '');
  let replyTo = $state(old?.reply_to ?? '');
  let signature = $state(old?.signature_html ?? '');
  let isDefault = $state(old?.is_default ?? false);
  let pgp = $state(old?.pgp_key ?? '');
  let smime = $state(old?.smime_cert ?? '');
  let sign = $state(old?.sign_by_default ?? false);
  let encrypt = $state(old?.encrypt_when_possible ?? false);

  const hasKey = $derived(pgp !== '' || smime !== '');
  const result = $derived<Identity>({
    id: old?.id ?? 0, account_id: old?.account_id ?? account.id, name: name.trim(), email: email.trim(), reply_to: replyTo.trim() || null, signature_html: signature, is_default: isDefault,
    pgp_key: pgp || null, smime_cert: smime || null, sign_by_default: sign && hasKey, encrypt_when_possible: encrypt && hasKey,
  });
  const initial = untrack(() => JSON.stringify(result));
  const dirty = $derived(JSON.stringify(result) !== initial);

  // ── Keys ──

  const keys = loaded(() => rpc('keys.list'), 'keys_changed');
  const title = (k: Key) => `…${groups(k.fingerprint).slice(-2).join(' ')}, created ${day(k.created)}`;
  function choices(scheme: CryptoScheme, chosen: string): { value: string; label: string }[] {
    const all = (keys.value ?? []).filter((k) => k.scheme === scheme && k.private);
    const own = all.filter((k) => usable(k) && k.emails.some((e) => e.toLowerCase() === email.trim().toLowerCase()));
    const out = own.map((k) => ({ value: k.fingerprint, label: title(k) }));
    // The present one stays visible, even if it should not be used any more.
    if (chosen && !own.some((k) => k.fingerprint === chosen)) {
      const k = all.find((x) => x.fingerprint === chosen);
      out.push({ value: chosen, label: k ? `${title(k)} (${usable(k) ? 'for another address' : 'no longer valid'})` : 'A key that is not on this computer' });
    }
    return out;
  }
  /** It can have been deleted, or was never moved here from another computer. Then nothing can be signed with it. */
  const missing = (chosen: string) => (chosen && keys.value && !keys.value.some((k) => k.private && k.fingerprint === chosen) ? 'This key is not on this computer. Choose another one or None.' : null);
  const pgpKeys = $derived(choices('open_pgp', pgp));
  const smimeKeys = $derived(choices('smime', smime));

  // ── Saving ──

  let tried = $state(false);
  const whole = (address: string) => /@.+\../.test(address);
  /** Only who has such an address, in a network of one's own, may send from one without a full domain. For all others it is a slip. */
  const valid = (address: string) => isAddress(address) && (whole(address) || !whole(account.email));
  const twice = $derived(account.identities.some((i) => i.id !== old?.id && i.email.toLowerCase() === email.trim().toLowerCase() && i.name === name.trim()));
  const wrong = $derived({
    email: email.trim() === '' ? 'Enter the address.' : !valid(email.trim()) ? 'This is not a mail address.' : twice ? 'This name and address are there already.' : null,
    replyTo: replyTo.trim() !== '' && !valid(replyTo.trim()) ? 'This is not a mail address.' : null,
    pgp: missing(pgp), smime: missing(smime),
  });
  async function save(): Promise<boolean> {
    tried = true;
    if (Object.values(wrong).some(Boolean)) return false;
    if (dirty) await rpc('identities.save', result);
    return true;
  }
</script>

<FormDialog title={old ? 'Edit address' : 'Add an address'} confirm="Save" {dirty} wide onsubmit={save} {onclose}>
  <div class="two">
    <Field label="Name" bind:value={name} hint="Recipients see it next to the address." autofocus={old === null && name === ''} />
    <Field label="Address" bind:value={email} inputmode="email" autofocus={old === null && name !== ''} error={tried ? wrong.email : null}
      hint={email.trim() !== '' && email.trim().toLowerCase() !== account.email.toLowerCase() ? 'Your mail server has to allow sending from it.' : null} />
  </div>
  <Field label="Replies go to" bind:value={replyTo} inputmode="email" placeholder="The same address" error={tried ? wrong.replyTo : null} />
  <RichField label="Signature" html={old?.signature_html ?? ''} placeholder="No signature" hint="Added below what you write." onchange={(html) => (signature = html)} />

  <div class="rows">
    {#if account.identities.some((i) => i.id !== old?.id)}
      <!-- One of them always is: another one is chosen by switching it on there. -->
      <Toggle label="Use it unless I choose another" hint={old?.is_default ? 'To change this, switch it on for another address.' : undefined} checked={isDefault} disabled={old?.is_default === true} onchange={(on) => (isDefault = on)} />
    {/if}
    <LoadError what="Your keys" of={keys} />
    {#if keys.value}
      {#if pgpKeys.length + smimeKeys.length === 0}
        <p>There is no key for signing and encrypting from this address yet. One is made when you first encrypt a message. If you already have one from another program, <button type="button" class="inline-link" onclick={() => router.settings('security')}>import it</button> instead.</p>
      {:else}
        <div class="two keys">
          {#if pgpKeys.length}<SelectField label="OpenPGP key" value={pgp} options={[{ value: '', label: 'None' }, ...pgpKeys]} error={wrong.pgp} onchange={(k) => (pgp = k)} />{/if}
          {#if smimeKeys.length}<SelectField label="S/MIME certificate" value={smime} options={[{ value: '', label: 'None' }, ...smimeKeys]} error={wrong.smime} onchange={(k) => (smime = k)} />{/if}
        </div>
        <Toggle label="Sign messages" hint={hasKey ? 'Recipients can check that a message comes from you and was not changed. It can still be switched off for each one.' : 'Needs a key.'} checked={sign && hasKey} disabled={!hasKey} onchange={(on) => (sign = on)} />
        <Toggle label="Encrypt when possible" hint={hasKey ? 'If there is a key for every recipient, only they and you can read the message.' : 'Needs a key of your own. Otherwise you could not read what you sent.'} checked={encrypt && hasKey} disabled={!hasKey} onchange={(on) => (encrypt = on)} />
      {/if}
    {/if}
  </div>
</FormDialog>

<style>
  .two { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; align-items: start; }
  .rows > :global(* + *) { border-top: 1px solid var(--line); }
  .keys { padding: 12px 0; }
  p { padding: 12px 0; color: var(--text-2); }
  @media (max-width: 560px) { .two { grid-template-columns: minmax(0, 1fr); } }
</style>
