<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { sentences } from '$lib/util/format';
  import { t } from '$lib/i18n/i18n.svelte';
  import { rpc, RpcError, shell, type CryptoScheme, type Key } from '$lib/ipc/client';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { schemeName } from '$lib/state/protection.svelte';
  import { router } from '$lib/state/router.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { sentence } from '$lib/util/signin';
  import { tick } from 'svelte';
  import Choices from '../form/Choices.svelte';
  import Toggle from '../form/Toggle.svelte';
  import NewPassphrase from '../NewPassphrase.svelte';

  let { entry, onclose }: { entry: OpenDraft; onclose: () => void } = $props();
  const p = $derived(entry.protection);
  const d = $derived(entry.draft);
  const schemes: readonly CryptoScheme[] = ['open_pgp', 'smime'];
  const ready = $derived(schemes.some((s) => p.own(s)));
  const choice = $derived(schemes.every((s) => p.own(s)) || (d.encrypt && schemes.every((s) => p.able(s))));

  let busy = $state(false);
  let failure = $state.raw<RpcError | null>(null);
  /** The key that was just made. Until there is a copy of it, a broken disk would lock its owner out. */
  let fresh = $state.raw<Key | null>(null);
  let saved = $state(false);
  /** What was just asked for. If it does not come about, the switches must not go on showing it. */
  let wanted = $state.raw<{ encrypt?: boolean; sign?: boolean }>({});
  let panel: HTMLElement | undefined;

  const words = $derived(
    p.blocked ? { title: d.encrypt ? t('compose.cannotBeEncryptedYet') : t('compose.cannotBeSignedYet'), text: d.encrypt && p.secret ? t('compose.theMessageIsNotSentUntil') : t('compose.theMessageIsNotSentUntil2') }
      // S/MIME has no place for the subject that other programs understand, so it stays outside.
      : d.encrypt ? { title: d.sign ? t('compose.encryptedAndSigned') : t('compose.encryptedNotSigned'), text: sentences(
        d.scheme === 'smime' ? t('compose.onlyYouAndTheRecipientsCan') : t('compose.onlyYouAndTheRecipientsCan2'),
        d.sign ? t('compose.theyCanCheckThatItComes') : t('compose.theyCannotCheckWhoWroteIt'),
        d.scheme === 'smime' && t('compose.theSubjectStaysReadableForEverybody')) }
      : d.sign ? { title: t('compose.signedNotEncrypted'), text: t('compose.theRecipientsCanCheckThatIt') }
        : { title: t('compose.notEncrypted'), text: t('compose.theMailProvidersOfEverybodyInvolved') },
  );

  const noKeyYet = $derived.by(() => {
    const email = entry.identity?.email;
    if (entry.draft.scheme === 'smime') return email ? t('compose.emailHasNoCertificateYet', { email }) : t('compose.thisSenderHasNoCertificateYet');
    return email ? t('compose.emailHasNoKeyYet', { email }) : t('compose.thisSenderHasNoKeyYet');
  });

  function toSettings(): void {
    onclose();
    router.settings('security');
  }
  /** Everything here is out of use while something is on its way, or makes way for something else. The keyboard stays. */
  async function stay(work: Promise<unknown>): Promise<void> {
    const from = document.activeElement as HTMLElement | null;
    await work;
    await tick();
    if (panel?.isConnected && !panel.contains(document.activeElement)) (from?.isConnected ? from : panel.querySelector('input'))?.focus();
  }
  /** Does what was asked for, and makes the key it needs first if there is none. */
  async function decide(what: { encrypt?: boolean; sign?: boolean }): Promise<void> {
    wanted = what;
    if (what.encrypt === false) await p.open();
    else if (ready || !(what.encrypt || what.sign) || (await create())) p.decide(what);
    wanted = {};
  }
  /** For all messages of this sender, as in the settings. What was chosen here is shown until that has gone round. */
  let always = $state.raw<boolean | null>(null);
  async function settle(encrypt_when_possible: boolean): Promise<void> {
    if (!entry.identity) return;
    always = encrypt_when_possible;
    failure = null;
    try {
      await rpc('identities.save', { ...entry.identity, encrypt_when_possible });
    } catch (e) {
      always = null;
      failure = RpcError.from(e);
    }
  }
  async function create(): Promise<boolean> {
    busy = true;
    failure = null;
    try {
      fresh = await rpc('keys.generate', { identity_id: d.identity_id, expires_days: null });
      saved = false;
      return true;
    } catch (e) {
      failure = RpcError.from(e);
      return false;
    } finally {
      busy = false;
    }
  }
  async function backUp(password: string): Promise<void> {
    if (!fresh) return;
    busy = true;
    failure = null;
    try {
      const path = await shell().pickSave({ title: t('compose.saveABackupOfYourKey'), name: `${fresh.emails[0] ?? 'key'}.asc` });
      if (path === null) return;
      await rpc('keys.export', { fingerprint: fresh.fingerprint, private: true, password, path });
      saved = true;
      toasts.show(t('compose.backupOfYourKeySaved'));
    } catch (e) {
      failure = RpcError.from(e);
    } finally {
      busy = false;
    }
  }
</script>

<div bind:this={panel} class="panel">
  <h2>{words.title}</h2>
  <p>{words.text}</p>

  {#if fresh && !saved}
    <section>
      <b>{t('compose.yourKeyIsReadySaveA')}</b>
      <p>{t('compose.withoutThisKeyNobodyCanRead')}</p>
      <NewPassphrase confirm={t('compose.saveBackup')} {busy} onchoose={(password) => void stay(backUp(password))} />
    </section>
  {:else}
    <Toggle label={t('compose.encrypt')} checked={wanted.encrypt ?? d.encrypt} disabled={busy || (d.encrypt && p.secret)}
      hint={d.encrypt && p.secret ? t('compose.theOriginalMessageWasEncryptedSo') : !ready ? entry.identity ? t('compose.createsAKeyForEmailFirst', { email: entry.identity.email }) : t('compose.createsAKeyForYouFirst') : undefined} onchange={(encrypt) => void stay(decide({ encrypt }))} />
    <Toggle label={t('compose.sign')} checked={wanted.sign ?? d.sign} disabled={busy} onchange={(sign) => void stay(decide({ sign }))} />
    {#if ready && entry.identity && (d.encrypt || entry.identity.encrypt_when_possible)}
      <Toggle label={t('compose.alwaysIfPossible')} checked={always ?? entry.identity.encrypt_when_possible} disabled={busy}
        hint={t('compose.whateverYouWriteAsEmailIs', { email: entry.identity.email })} onchange={(on) => void stay(settle(on))} />
    {/if}
    {#if (d.encrypt || d.sign) && !p.own(d.scheme)}
      <section>
        <p>{sentences(noKeyYet, d.encrypt ? t('compose.withoutOneYouCouldNotRead') : t('compose.signingTakesOne'))}</p>
        {#if d.scheme === 'smime'}<button type="button" class="btn" onclick={toSettings}>{t('compose.importACertificate')}</button>
        {:else}<button type="button" class="btn" disabled={busy} onclick={() => void stay(create())}>{t('compose.createAKey2')}</button>{/if}
      </section>
    {/if}
    {#if choice}
      <div class="scheme"><span id="{entry.key}-scheme">{t('compose.standard')}</span><Choices labelledby="{entry.key}-scheme" value={d.scheme} options={schemes.map((value) => ({ value, label: schemeName(value) }))} onchange={(scheme) => p.decide({ scheme })} /></div>
    {/if}
  {/if}

  {#if failure}
    <p class="wrong" role="alert">{sentence(failure.message)} {#if !ready}<button type="button" onclick={toSettings}>{t('compose.importAKey')}</button>{/if}</p>
  {/if}

  {#if d.encrypt && p.missing.length > 0}
    <section>
      <b>{t('compose.noKeyForEncryption')}</b>
      <ul>
        {#each p.missing as a (a.email)}
          {const s = $derived(p.search.get(a.email))}
          <li>
            <span class="who"><span class="ellipsis" title={a.email}>{a.email}</span>{#if typeof s === 'object'}<small role="status">{s.problem}</small>{/if}</span>
            <button type="button" aria-disabled={s === 'looking'} onclick={() => { if (s !== 'looking') void p.find([a.email]); }}>{s === 'looking' ? t('compose.looking') : t('compose.lookUp')}</button>
            <button type="button" onclick={() => p.dropMissing([a.email])}>{t('common.remove')}</button>
          </li>
        {/each}
      </ul>
    </section>
  {/if}
  {#each p.notes as n (n.email)}<p class="note"><b>{n.email}</b>: {engine(n.note)}</p>{/each}
</div>

<style>
  .panel { width: min(360px, calc(100vw - 32px)); padding: 10px 14px; }
  h2 { padding-bottom: 4px; font-size: 15px; font-weight: 620; }
  p { font-size: 13px; line-height: 1.45; color: var(--text-2); }
  /* The two switches. The form for the passphrase has labels as well, with spacing of its own. */
  .panel > :global(label) { min-height: 46px; padding: 6px 0; }
  h2 + p { padding-bottom: 6px; }
  section { display: grid; gap: 8px; margin-top: 10px; padding-top: 12px; border-top: 1px solid var(--line); }
  b { font-weight: 620; }
  .scheme { display: flex; align-items: center; justify-content: space-between; min-height: 46px; }
  ul { margin: 0; padding: 0; list-style: none; }
  li { display: flex; align-items: center; gap: 2px; min-height: 36px; }
  .who { flex: 1; min-width: 0; display: grid; }
  small { font-size: 12px; color: var(--text-3); }
  li button, .wrong button { flex: none; height: 28px; padding: 0 9px; border-radius: var(--r-1); font-weight: 600; color: var(--accent); }
  li button:hover, .wrong button:hover { background: var(--hover); }
  li button[aria-disabled='true'] { opacity: 0.55; }
  .wrong { margin-top: 8px; color: var(--danger); }
  .note { margin-top: 8px; color: var(--warn); overflow-wrap: anywhere; }
</style>
