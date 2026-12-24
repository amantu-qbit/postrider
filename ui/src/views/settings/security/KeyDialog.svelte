<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // Everything about one key, and what can be done with it.
  import Failure from '$lib/components/form/Failure.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Modal from '$lib/components/form/Modal.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { rpc, RpcError, shell, type Identity, type Key, type KeyTrust } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { day, sentences } from '$lib/util/format';
  import { commonName, compare, fileName, health, origin, ownerOf, rivals, same, schemeName, usable, vouched } from '$lib/util/keys';
  import { visible } from '$lib/util/visible';
  import Fingerprint from './Fingerprint.svelte';

  interface Props {
    key: Key;
    all: readonly Key[];
    /** What to know about how it got here. */
    note?: string;
    onclose: () => void;
    /** Save the private part to a file. */
    onbackup: () => void;
    ondelete: () => void;
    /** Say how long it is good for, or that it is not to be used any more. Only for one's own. */
    onexpiry: () => void;
    onrevoke: () => void;
    /** Another key that is mentioned here. */
    onshow: (k: Key) => void;
  }
  let { key: k, all, note, onclose, onbackup, ondelete, onexpiry, onrevoke, onshow }: Props = $props();

  const who = $derived(ownerOf(k));
  const issuer = $derived(k.issuer === null ? null : commonName(k.issuer));
  const state_ = $derived(health(k));
  const others = $derived(usable(k) ? rivals(k, all) : []);
  const better = $derived(others.filter((o) => o.in_use));
  /** The user has found out already which one is right. */
  const settled = $derived(k.trust === 'verified' && k.in_use);
  /** Only the owner can change a key, and a certificate only the authority that issued it. */
  const mayChange = $derived(k.private && k.scheme === 'open_pgp');

  // ── For which addresses it signs ──
  const mine = $derived(app.accounts.flatMap((a) => a.identities));
  const holds = (i: Identity) => same(k.scheme === 'smime' ? i.smime_cert : i.pgp_key, k.fingerprint);
  const signs = $derived(mine.filter(holds));
  const could = $derived(k.private && usable(k) ? mine.filter((i) => !holds(i) && k.emails.some((e) => e.toLowerCase() === i.email.toLowerCase())) : []);

  // ── What is done with it. Messages stay in the window: anything outside of it is out of reach. ──
  let busy = $state(false);
  let error = $state.raw<RpcError | null>(null);
  let said = $state('');
  async function run(work: () => Promise<string | null>): Promise<void> {
    if (busy) return;
    [busy, error, said] = [true, null, ''];
    try {
      said = (await work()) ?? '';
    } catch (e) {
      error = RpcError.from(e);
    }
    busy = false;
  }
  const trust = (as: KeyTrust, words: string) => run(async () => { await rpc('keys.set_trust', { fingerprint: k.fingerprint, trust: as }); given = ''; return words; });
  const useFor = (i: Identity) => run(async () => {
    await rpc('identities.save', { ...i, ...(k.scheme === 'smime' ? { smime_cert: k.fingerprint } : { pgp_key: k.fingerprint }) });
    return t('security.thisKeyNowBelongsToEmail', { email: i.email });
  });
  const copy = (text: string, words: string) => run(async () => { await navigator.clipboard.writeText(text); return words; });
  const copyKey = () => run(async () => {
    const { data } = await rpc('keys.export', { fingerprint: k.fingerprint, private: false, password: null, path: null });
    await navigator.clipboard.writeText(data ?? '');
    return t('security.thePublicKeyIsCopiedYou');
  });
  const saveKey = () => run(async () => {
    const { fingerprint } = k;
    const path = await shell().pickSave({ title: t('security.saveThePublicKey'), name: fileName(k, false) });
    if (path === null) return null;
    await rpc('keys.export', { fingerprint, private: false, password: null, path });
    return t('security.thePublicKeyIsSavedYou');
  });

  // ── Comparing ──
  let given = $state('');
  const result = $derived(given.trim() ? compare(k.fingerprint, given) : null);
</script>

{#snippet b(text: string)}<b>{text}</b>{/snippet}

<Modal title={who} {onclose} wide>
  <div class="all">
    {#if note}<Notice icon="info">{note}</Notice>{/if}
    {#if state_ === 'revoked' && mayChange}
      <Notice icon="block" tone="danger">{t('security.youHaveRevokedThisKeyIt')}</Notice>
    {:else if state_ === 'revoked'}
      <Notice icon="block" tone="danger">{k.private ? t('security.thisCertificateHasBeenRevokedFor') : t('security.theOwnerHasRevokedThisKey')}</Notice>
    {:else if state_ === 'expired'}
      <Notice icon="block" tone="danger">{sentences(t('security.thisKeyHasExpiredItIs'), !k.private && t('security.askWhoForANewOne', { who }))}
        {#snippet actions()}{#if mayChange}<button type="button" onclick={onexpiry}>{t('security.extend')}</button>{/if}{/snippet}
      </Notice>
    {:else if state_ === 'ending' && k.private}
      <Notice icon="warning" tone="warn">{sentences(t('security.thisKeyIsValidUntilDate', { date: day(k.expires!) }), k.scheme !== 'smime' ? t('security.afterThatMailCanNoLonger')
          : issuer === null ? t('security.askWhoeverIssuedItForA')
          : t('security.askNameForANewCertificate', { name: issuer }))}
        {#snippet actions()}{#if mayChange}<button type="button" onclick={onexpiry}>{t('security.extend')}</button>{/if}{/snippet}
      </Notice>
    {/if}
    {#if others.length && !k.private}
      <Notice icon={settled ? 'info' : 'warning'} tone={settled ? 'info' : 'warn'}>
        {settled ? t('security.thereAreCountOtherKeysFor', { count: others.length }) : t('security.thereAreCountOtherKeysFor2', { count: others.length })}
        {#if !settled}{t('security.peopleGetANewKeyWith')}{/if}
        {k.in_use ? t('security.mailIsEncryptedWithThisOne') : better.length ? others.length === 1 ? t('security.mailIsEncryptedWithTheOther') : t('security.mailIsEncryptedWithAnotherOne') : t('security.mailIsEncryptedWithNoneOf')}
        {#if !settled}{t('security.compareTheFingerprintsToFindOut')}{/if}
        {#snippet actions()}{#each others.slice(0, 3) as o (o.fingerprint)}<button type="button" onclick={() => onshow(o)}>{others.length === 1 ? t('security.showTheOtherOne') : t('security.showTheOneFromDate', { date: day(o.created) })}</button>{/each}{/snippet}
      </Notice>
    {:else if !k.private && usable(k) && !k.in_use}
      <Notice icon="info">{t('security.nothingIsEncryptedWithThisKey', { count: k.emails.length })}</Notice>
    {/if}

    <dl>
      <dt>{t('security.addresses', { count: k.emails.length })}</dt><dd>{visible(k.emails.join(', ')) || t('common.none')}</dd>
      <dt>{t('security.kind')}</dt><dd>{k.private ? t('security.kindAlgorithmWithThePrivatePart', { kind: schemeName(k), algorithm: k.algorithm }) : `${schemeName(k)}, ${k.algorithm}`}</dd>
      <dt>{t('security.created')}</dt><dd>{day(k.created)}</dd>
      <dt>{t('security.validUntil')}</dt><dd>{k.expires === null ? t('security.noEnd') : day(k.expires)}{#if mayChange && !k.revoked}{' '}<button type="button" class="inline-link" onclick={onexpiry}>{t('common.change')}</button>{/if}</dd>
      {#if k.issuer}<dt>{t('security.issuedBy')}</dt><dd title={k.issuer}>{issuer}</dd>{/if}
      {#if k.source !== 'own'}<dt>{t('security.origin')}</dt><dd>{origin(k)}</dd>{/if}
      {#if k.private}<dt>{t('security.belongsTo')}</dt><dd>{signs.length ? signs.map((i) => i.email).join(', ') : t('security.noAddressItIsOnlyUsed')}</dd>{/if}
    </dl>
    {#each could as i (i.id)}
      <p class="offer"><span><T k="security.signAndEncryptMailFromWith" values={{ email: i.email }} {b} /></span><button type="button" class="btn" disabled={busy} onclick={() => useFor(i)}>{t('security.useThisKey')}</button></p>
    {/each}

    <div>
      <h3>{t('security.fingerprint')}</h3>
      <div class="print"><Fingerprint value={k.fingerprint} /><button type="button" class="btn quiet" onclick={() => copy(k.fingerprint, t('security.theFingerprintIsCopied'))}>{t('common.copy')}</button></div>
      {#if k.private}<p class="small">{t('security.readItToPeopleWhoWant')}</p>{/if}
    </div>

    {#if !k.private && (state_ === 'good' || state_ === 'ending')}
      <div class="verify">
        {#if k.trust === 'verified' && vouched(k)}
          <p class="good"><Icon name="shield" size={18} />{t('security.issuerHasCheckedWhoseCertificate', { issuer })}</p>
          <div class="buttons">
            <button type="button" class="btn quiet danger" disabled={busy} onclick={() => trust('rejected', t('security.theKeyIsRejected'))}>{t('security.doNotUseIt')}</button>
            <!-- Another key was there before it, and nobody but the user changes that. -->
            {#if !k.in_use}<button type="button" class="btn" disabled={busy} onclick={() => trust('verified', t('security.thisOneIsUsedFromNow'))}>{t('security.useThisOne')}</button>{/if}
          </div>
        {:else if k.trust === 'verified'}
          <p class="good"><Icon name="shield" size={18} />{t('security.youHaveComparedTheFingerprintThis', { who })}</p>
          <button type="button" class="btn quiet" disabled={busy} onclick={() => trust('unverified', t('security.theKeyCountsAsNotVerified'))}>{t('security.takeBack')}</button>
        {:else if k.trust === 'rejected'}
          <p class="bad"><Icon name="block" size={18} />{t('security.youHaveRejectedThisKeyNothing')}</p>
          <button type="button" class="btn quiet" disabled={busy} onclick={() => trust('unverified', vouched(k) ? t('security.theKeyCanBeUsedAgain') : t('security.theKeyCanBeUsedAgain2'))}>{t('security.allowItAgain')}</button>
        {:else}
          <h3>{t('security.isThisReallyTheKeyOf', { who })}</h3>
          <p>{k.issuer ? t('security.issuerSaysSoButThatIs', { issuer }) : t('security.nobodyHasCheckedYet')} {t('security.letThemReadTheFingerprintOf')}</p>
          <Field mono label={t('security.orPasteAFingerprintThatYou')} bind:value={given}
            error={result === 'different' ? t('security.thisIsADifferentFingerprintThe') : null}
            hint={result === 'same' ? t('security.itIsTheSame') : result === 'incomplete' ? t('security.thisIsOnlyAPartOnly') : null} />
          <div class="buttons">
            <button type="button" class="btn quiet danger" disabled={busy} onclick={() => trust('rejected', t('security.theKeyIsRejected'))}>{t('security.itIsDifferent')}</button>
            <button type="button" class="btn primary" disabled={busy || result === 'different' || result === 'incomplete'} onclick={() => trust('verified', t('security.theKeyIsVerified'))}>{t('security.itIsTheSame2')}</button>
          </div>
        {/if}
      </div>
    {/if}

    <Failure {error} />
    <p class="small" role="status">{said}</p>
    <div class="bottom">
      <button type="button" class="btn quiet danger" onclick={ondelete}>{t('common.delete')}</button>
      {#if mayChange && !k.revoked}<button type="button" class="btn quiet danger" onclick={onrevoke}>{t('security.revoke')}</button>{/if}
      <span></span>
      <button type="button" class="btn" disabled={busy} onclick={copyKey}>{t('security.copyPublicKey')}</button>
      <button type="button" class="btn" disabled={busy} onclick={saveKey}>{t('security.savePublicKey')}</button>
      {#if k.private}<button type="button" class="btn" onclick={onbackup}>{t('security.saveABackup')}</button>{/if}
    </div>
  </div>
</Modal>

<style>
  .all { display: grid; gap: 16px; }
  .all > :global(.notice) { margin: 0; }
  dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 6px 18px; margin: 0; }
  dt { color: var(--text-3); }
  dd { margin: 0; overflow-wrap: anywhere; }
  h3 { margin-bottom: 6px; font-size: 13.5px; font-weight: 650; }
  p { color: var(--text-2); }
  b { font-weight: 600; color: var(--text); }
  .small { font-size: 12.5px; color: var(--text-3); }
  .print + .small { margin-top: 6px; }
  .small:empty { display: none; }
  .print { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .offer { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 14px; border-radius: var(--r-2); background: var(--soft); }
  .offer span { min-width: 0; overflow-wrap: anywhere; }
  .verify { display: grid; gap: 10px; padding-top: 16px; border-top: 1px solid var(--line); }
  .verify h3 { margin: 0; }
  .verify > .btn { justify-self: start; }
  .good, .bad { display: flex; align-items: center; gap: 9px; color: var(--text); }
  .good :global(svg) { color: var(--ok); }
  .bad :global(svg) { color: var(--danger); }
  .buttons { display: flex; justify-content: flex-end; gap: 8px; }
  .bottom { display: flex; flex-wrap: wrap; gap: 8px; padding-top: 14px; border-top: 1px solid var(--line); }
  .bottom span { flex: 1; }
</style>
