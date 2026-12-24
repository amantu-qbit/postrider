<script lang="ts">
  // Everything about one key, and what can be done with it.
  import Failure from '$lib/components/form/Failure.svelte';
  import Field from '$lib/components/form/Field.svelte';
  import Modal from '$lib/components/form/Modal.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { rpc, RpcError, shell, type Identity, type Key, type KeyTrust } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { day } from '$lib/util/format';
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
  const trust = (t: KeyTrust, words: string) => run(async () => { await rpc('keys.set_trust', { fingerprint: k.fingerprint, trust: t }); given = ''; return words; });
  const useFor = (i: Identity) => run(async () => {
    await rpc('identities.save', { ...i, ...(k.scheme === 'smime' ? { smime_cert: k.fingerprint } : { pgp_key: k.fingerprint }) });
    return `This key now belongs to ${i.email}.`;
  });
  const copy = (text: string, words: string) => run(async () => { await navigator.clipboard.writeText(text); return words; });
  const copyKey = () => run(async () => {
    const { data } = await rpc('keys.export', { fingerprint: k.fingerprint, private: false, password: null, path: null });
    await navigator.clipboard.writeText(data ?? '');
    return 'The public key is copied. You can give it to anyone.';
  });
  const saveKey = () => run(async () => {
    const { fingerprint } = k;
    const path = await shell().pickSave({ title: 'Save the public key', name: fileName(k, false) });
    if (path === null) return null;
    await rpc('keys.export', { fingerprint, private: false, password: null, path });
    return 'The public key is saved. You can give it to anyone.';
  });

  // ── Comparing ──
  let given = $state('');
  const result = $derived(given.trim() ? compare(k.fingerprint, given) : null);
</script>

<Modal title={who} {onclose} wide>
  <div class="all">
    {#if note}<Notice icon="info">{note}</Notice>{/if}
    {#if state_ === 'revoked' && mayChange}
      <Notice icon="block" tone="danger">You have revoked this key. It still opens older mail. Those who have it go on using it until they hear of that, so send them the public key once more.</Notice>
    {:else if state_ === 'revoked'}
      <Notice icon="block" tone="danger">{k.private ? 'This certificate has been revoked' : 'The owner has revoked this key'}, for example because it was lost or stolen. It is only used to read and check older mail.</Notice>
    {:else if state_ === 'expired'}
      <Notice icon="block" tone="danger">This key has expired. It is only used to read and check older mail.{#if !k.private}{' '}Ask {who} for a new one.{/if}
        {#snippet actions()}{#if mayChange}<button type="button" onclick={onexpiry}>Extend</button>{/if}{/snippet}
      </Notice>
    {:else if state_ === 'ending' && k.private}
      <Notice icon="warning" tone="warn">This key is valid until {day(k.expires!)}. {k.scheme === 'smime' ? `Ask ${issuer ?? 'whoever issued it'} for a new certificate in time and import it. Keep this one, or you cannot read older mail any more.` : 'After that, mail can no longer be encrypted to it.'}
        {#snippet actions()}{#if mayChange}<button type="button" onclick={onexpiry}>Extend</button>{/if}{/snippet}
      </Notice>
    {/if}
    {#if others.length && !k.private}
      <Notice icon={settled ? 'info' : 'warning'} tone={settled ? 'info' : 'warn'}>
        {others.length === 1 ? 'There is another key' : `There are ${others.length} other keys`} for this address{settled ? (others.length === 1 ? ', which is not used' : ', which are not used') : ''}.
        {#if !settled}People get a new key with a new computer, but it can also mean that somebody wants to read along.{/if}
        {k.in_use ? 'Mail is encrypted with this one.' : better.length ? `Mail is encrypted with ${others.length === 1 ? 'the other one' : 'another one'}, not with this one.` : 'Mail is encrypted with none of them.'}
        {#if !settled}Compare the fingerprints to find out which is right.{/if}
        {#snippet actions()}{#each others.slice(0, 3) as o (o.fingerprint)}<button type="button" onclick={() => onshow(o)}>Show {others.length === 1 ? 'the other one' : `the one from ${day(o.created)}`}</button>{/each}{/snippet}
      </Notice>
    {:else if !k.private && usable(k) && !k.in_use}
      <Notice icon="info">Nothing is encrypted with this key. It is only made for signing, or nobody but the key itself says that it belongs to {k.emails.length > 1 ? 'these addresses' : 'this address'}. If you make sure that it is the right one, it is used as soon as it can be.</Notice>
    {/if}

    <dl>
      <dt>{k.emails.length > 1 ? 'Addresses' : 'Address'}</dt><dd>{visible(k.emails.join(', ')) || 'None'}</dd>
      <dt>Kind</dt><dd>{schemeName(k)}, {k.algorithm}{#if k.private}, with the private part{/if}</dd>
      <dt>Created</dt><dd>{day(k.created)}</dd>
      <dt>Valid until</dt><dd>{k.expires === null ? 'No end' : day(k.expires)}{#if mayChange && !k.revoked}{' '}<button type="button" class="inline-link" onclick={onexpiry}>Change</button>{/if}</dd>
      {#if k.issuer}<dt>Issued by</dt><dd title={k.issuer}>{issuer}</dd>{/if}
      {#if k.source !== 'own'}<dt>Origin</dt><dd>{origin(k)}</dd>{/if}
      {#if k.private}<dt>Belongs to</dt><dd>{signs.length ? signs.map((i) => i.email).join(', ') : 'No address. It is only used to read older mail.'}</dd>{/if}
    </dl>
    {#each could as i (i.id)}
      <p class="offer"><span>Sign and encrypt mail from <b>{i.email}</b> with this key?</span><button type="button" class="btn" disabled={busy} onclick={() => useFor(i)}>Use this key</button></p>
    {/each}

    <div>
      <h3>Fingerprint</h3>
      <div class="print"><Fingerprint value={k.fingerprint} /><button type="button" class="btn quiet" onclick={() => copy(k.fingerprint, 'The fingerprint is copied.')}>Copy</button></div>
      {#if k.private}<p class="small">Read it to people who want to make sure that your key is really yours.</p>{/if}
    </div>

    {#if !k.private && (state_ === 'good' || state_ === 'ending')}
      <div class="verify">
        {#if k.trust === 'verified' && vouched(k)}
          <p class="good"><Icon name="shield" size={18} />“{issuer}” has checked whose certificate this is. It is one of the authorities that mail programs trust.</p>
          <div class="buttons">
            <button type="button" class="btn quiet danger" disabled={busy} onclick={() => trust('rejected', 'The key is rejected.')}>Do not use it</button>
            <!-- Another key was there before it, and nobody but the user changes that. -->
            {#if !k.in_use}<button type="button" class="btn" disabled={busy} onclick={() => trust('verified', 'This one is used from now on, if it can encrypt.')}>Use this one</button>{/if}
          </div>
        {:else if k.trust === 'verified'}
          <p class="good"><Icon name="shield" size={18} />You have compared the fingerprint. This key is really the one of {who}.</p>
          <button type="button" class="btn quiet" disabled={busy} onclick={() => trust('unverified', 'The key counts as not verified again.')}>Take back</button>
        {:else if k.trust === 'rejected'}
          <p class="bad"><Icon name="block" size={18} />You have rejected this key. Nothing is encrypted with it.</p>
          <button type="button" class="btn quiet" disabled={busy} onclick={() => trust('unverified', vouched(k) ? 'The key can be used again.' : 'The key can be used again, but it is not verified.')}>Allow it again</button>
        {:else}
          <h3>Is this really the key of {who}?</h3>
          <p>{#if k.issuer}“{issuer}” says so, but that is not one of the authorities that mail programs trust. Let{:else}Nobody has checked yet. Let{/if} them read the fingerprint of their key to you, in person or on the phone. Not by mail: whoever can exchange a key can also change a message.</p>
          <Field mono label="Or paste a fingerprint that you got in a safe way" bind:value={given}
            error={result === 'different' ? 'This is a different fingerprint. The key belongs to somebody else.' : null}
            hint={result === 'same' ? 'It is the same.' : result === 'incomplete' ? 'This is only a part. Only the whole fingerprint proves anything.' : null} />
          <div class="buttons">
            <button type="button" class="btn quiet danger" disabled={busy} onclick={() => trust('rejected', 'The key is rejected.')}>It is different</button>
            <button type="button" class="btn primary" disabled={busy || result === 'different' || result === 'incomplete'} onclick={() => trust('verified', 'The key is verified.')}>It is the same</button>
          </div>
        {/if}
      </div>
    {/if}

    <Failure {error} />
    <p class="small" role="status">{said}</p>
    <div class="bottom">
      <button type="button" class="btn quiet danger" onclick={ondelete}>Delete</button>
      {#if mayChange && !k.revoked}<button type="button" class="btn quiet danger" onclick={onrevoke}>Revoke</button>{/if}
      <span></span>
      <button type="button" class="btn" disabled={busy} onclick={copyKey}>Copy public key</button>
      <button type="button" class="btn" disabled={busy} onclick={saveKey}>Save public key</button>
      {#if k.private}<button type="button" class="btn" onclick={onbackup}>Save a backup</button>{/if}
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
  .offer { display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 10px 14px; border-radius: 10px; background: var(--soft); }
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
