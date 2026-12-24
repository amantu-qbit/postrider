<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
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
  const title = (k: Key) => t('accounts.fingerprintCreatedDate', { fingerprint: groups(k.fingerprint).slice(-2).join(' '), date: day(k.created) });
  function choices(scheme: CryptoScheme, chosen: string): { value: string; label: string }[] {
    const all = (keys.value ?? []).filter((k) => k.scheme === scheme && k.private);
    const own = all.filter((k) => usable(k) && k.emails.some((e) => e.toLowerCase() === email.trim().toLowerCase()));
    const out = own.map((k) => ({ value: k.fingerprint, label: title(k) }));
    // The present one stays visible, even if it should not be used any more.
    if (chosen && !own.some((k) => k.fingerprint === chosen)) {
      const k = all.find((x) => x.fingerprint === chosen);
      out.push({ value: chosen, label: k ? `${title(k)} (${usable(k) ? t('accounts.forAnotherAddress') : t('accounts.noLongerValid')})` : t('accounts.aKeyThatIsNotOn') });
    }
    return out;
  }
  /** It can have been deleted, or was never moved here from another computer. Then nothing can be signed with it. */
  const missing = (chosen: string) => (chosen && keys.value && !keys.value.some((k) => k.private && k.fingerprint === chosen) ? t('accounts.thisKeyIsNotOnThis') : null);
  const pgpKeys = $derived(choices('open_pgp', pgp));
  const smimeKeys = $derived(choices('smime', smime));

  // ── Saving ──

  let tried = $state(false);
  const whole = (address: string) => /@.+\../.test(address);
  /** Only who has such an address, in a network of one's own, may send from one without a full domain. For all others it is a slip. */
  const valid = (address: string) => isAddress(address) && (whole(address) || !whole(account.email));
  const twice = $derived(account.identities.some((i) => i.id !== old?.id && i.email.toLowerCase() === email.trim().toLowerCase() && i.name === name.trim()));
  const wrong = $derived({
    email: email.trim() === '' ? t('accounts.enterTheAddress') : !valid(email.trim()) ? t('accounts.thisIsNotAMailAddress') : twice ? t('accounts.thisNameAndAddressAreThere') : null,
    replyTo: replyTo.trim() !== '' && !valid(replyTo.trim()) ? t('accounts.thisIsNotAMailAddress') : null,
    pgp: missing(pgp), smime: missing(smime),
  });
  async function save(): Promise<boolean> {
    tried = true;
    if (Object.values(wrong).some(Boolean)) return false;
    if (dirty) await rpc('identities.save', result);
    return true;
  }
</script>

<FormDialog title={old ? t('accounts.editAddress') : t('accounts.addAnAddress')} confirm={t('common.save')} {dirty} wide onsubmit={save} {onclose}>
  <div class="two">
    <Field label={t('common.name')} bind:value={name} hint={t('accounts.recipientsSeeItNextToThe')} autofocus={old === null && name === ''} />
    <Field label={t('common.address')} bind:value={email} inputmode="email" autofocus={old === null && name !== ''} error={tried ? wrong.email : null}
      hint={email.trim() !== '' && email.trim().toLowerCase() !== account.email.toLowerCase() ? t('accounts.yourMailServerHasToAllow') : null} />
  </div>
  <Field label={t('accounts.repliesGoTo')} bind:value={replyTo} inputmode="email" placeholder={t('accounts.theSameAddress')} error={tried ? wrong.replyTo : null} />
  <RichField label={t('accounts.signature')} html={old?.signature_html ?? ''} placeholder={t('accounts.noSignature')} hint={t('accounts.addedBelowWhatYouWrite')} onchange={(html) => (signature = html)} />

  <div class="rows">
    {#if account.identities.some((i) => i.id !== old?.id)}
      <!-- One of them always is: another one is chosen by switching it on there. -->
      <Toggle label={t('accounts.useItUnlessIChooseAnother')} hint={old?.is_default ? t('accounts.toChangeThisSwitchItOn') : undefined} checked={isDefault} disabled={old?.is_default === true} onchange={(on) => (isDefault = on)} />
    {/if}
    <LoadError what={t('accounts.yourKeys')} of={keys} />
    {#if keys.value}
      {#if pgpKeys.length + smimeKeys.length === 0}
        <p><T k="accounts.thereIsNoKeyForSigning">{#snippet link(text: string)}<button type="button" class="inline-link" onclick={() => router.settings('security')}>{text}</button>{/snippet}</T></p>
      {:else}
        <div class="two keys">
          {#if pgpKeys.length}<SelectField label={t('accounts.openpgpKey')} value={pgp} options={[{ value: '', label: t('common.none') }, ...pgpKeys]} error={wrong.pgp} onchange={(k) => (pgp = k)} />{/if}
          {#if smimeKeys.length}<SelectField label={t('accounts.smimeCertificate')} value={smime} options={[{ value: '', label: t('common.none') }, ...smimeKeys]} error={wrong.smime} onchange={(k) => (smime = k)} />{/if}
        </div>
        <Toggle label={t('accounts.signMessages')} hint={hasKey ? t('accounts.recipientsCanCheckThatAMessage') : t('accounts.needsAKey')} checked={sign && hasKey} disabled={!hasKey} onchange={(on) => (sign = on)} />
        <Toggle label={t('accounts.encryptWhenPossible')} hint={hasKey ? t('accounts.ifThereIsAKeyFor') : t('accounts.needsAKeyOfYourOwn')} checked={encrypt && hasKey} disabled={!hasKey} onchange={(on) => (encrypt = on)} />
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
