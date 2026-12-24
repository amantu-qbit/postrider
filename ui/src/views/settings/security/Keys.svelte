<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // Encryption keys: the user's own, and those of the people they write to.
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { rpc, RpcError, type ImportKeyRes, type Key } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { router } from '$lib/state/router.svelte';
  import { attempt, dialogs, toasts } from '$lib/state/ui.svelte';
  import { isAddress } from '$lib/util/address';
  import { day, listed, sentences } from '$lib/util/format';
  import { byOwner, ownerOf, rivals, same, schemeName, standing, trouble, usable, type Standing } from '$lib/util/keys';
  import { onDestroy } from 'svelte';
  import BackupDialog from './BackupDialog.svelte';
  import CreateDialog from './CreateDialog.svelte';
  import ExpiryDialog from './ExpiryDialog.svelte';
  import Few from './Few.svelte';
  import ImportDialog from './ImportDialog.svelte';
  import KeyDialog from './KeyDialog.svelte';
  import RevokeDialog from './RevokeDialog.svelte';

  const keys = loaded(() => rpc('keys.list'), 'keys_changed');
  const all = $derived(keys.value ?? []);
  const own = $derived(all.filter((k) => k.private).sort(byOwner));
  const others = $derived(all.filter((k) => !k.private).sort(byOwner));

  const identities = $derived(app.accounts.flatMap((a) => a.identities));
  const signs = (k: Key) => identities.filter((i) => same(k.scheme === 'smime' ? i.smime_cert : i.pgp_key, k.fingerprint)).map((i) => i.email);
  /** Those without an OpenPGP key that works. */
  const keyless = $derived(identities.filter((i) => !own.some((k) => same(k.fingerprint, i.pgp_key) && usable(k))));
  const mine = (k: Key): Standing => trouble(k) ?? (signs(k).length ? { text: t('security.inUse'), tone: 'good', icon: 'check' } : { text: t('security.onlyForOlderMail'), tone: 'plain', icon: 'key' });

  let open = $state.raw<{ what: 'create' | 'import' } | { what: 'key' | 'backup' | 'expiry' | 'revoke'; key: Key; note?: string } | null>(null);
  /** As it is now, if it is still there. */
  const current = $derived(open && 'key' in open ? (all.find((k) => same(k.fingerprint, (open as { key: Key }).key.fingerprint)) ?? open.key) : null);
  const show = (key: Key, note?: string) => (open = { what: 'key', key, note });
  $effect(() => {
    const [email, known] = [router.doubted?.toLowerCase(), keys.value];
    if (email === undefined || !known) return;
    router.doubted = null;
    const theirs = known.filter((k) => !k.private && k.emails.some((e) => e.toLowerCase() === email));
    const [first] = theirs.sort((a, b) => Number(usable(b)) - Number(usable(a)) || Number(a.in_use) - Number(b.in_use) || b.created - a.created);
    if (first) show(first);
  });
  /** Closes its window, but not one that was opened meanwhile. */
  const leave = (k: Key) => { if (same(current?.fingerprint ?? null, k.fingerprint)) open = null; };
  let gone = false;
  onDestroy(() => (gone = true));
  /** One broken disk, and a new key without a copy is lost, with all mail that was encrypted to it. */
  let fresh = $state.raw<Key | null>(null);

  let looking = $state(false);
  async function lookUp(): Promise<void> {
    if (looking) return;
    for (let email = '', text = t('security.postriderAsksTheMailProviderOf'); ; ) {
      const given = await dialogs.ask({ title: t('security.lookForAKey'), text, confirm: t('security.look'), input: { label: t('common.address'), value: email, placeholder: 'someone@example.com' } });
      if (given === null) return;
      email = given.trim();
      if (!isAddress(email)) { text = t('security.thisIsNotAMailAddress'); continue; }
      looking = true;
      try {
        const found = await rpc('keys.lookup', { email });
        await keys.load();
        if (!found[0]) toasts.show(t('security.theProviderHasNoKeyFor', { email }));
        // That can have taken a while, and what was typed into another window meanwhile must not go away with it.
        else if (open || gone) toasts.show(t('security.theKeyForEmailWasFound', { email }));
        else show(found[0]);
        return;
      } catch (e) {
        text = t('security.itCouldNotBeAskedMessage', { message: engine(RpcError.from(e).message) });
      } finally {
        looking = false;
      }
    }
  }
  async function imported({ keys: found, skipped }: ImportKeyRes): Promise<void> {
    await keys.load();
    const [first] = found;
    const left = !skipped ? '' : t('security.countOtherKeysInItAre', { count: skipped });
    // Whose key it is can only be judged by looking at it.
    if (found.length === 1 && first) show(first, left || undefined);
    else toasts.show([t('security.countKeysImported', { count: found.length }), left].filter(Boolean).join('. '), { seconds: left ? 15 : undefined });
  }
  async function remove(k: Key): Promise<void> {
    const who = ownerOf(k);
    const text = k.private
      ? sentences(t('security.mailThatWasEncryptedToIt'), signs(k).length > 0 && t('security.mailFromNamesIsNoLonger', { names: listed(signs(k)) }))
      : t('security.mailToEmailIsNoLonger', { email: k.emails[0] ?? who });
    if (!(await dialogs.confirm({ title: k.private ? t('security.deleteYourKey') : t('security.deleteTheKeyOfWho', { who }), text, confirm: k.private ? t('security.deleteForGood') : 'Delete', danger: true }))) return;
    try {
      await rpc('keys.delete', { fingerprint: k.fingerprint });
      await keys.load();
      leave(k);
      if (same(fresh?.fingerprint ?? null, k.fingerprint)) fresh = null;
      toasts.show(k.private ? t('security.yourKeyIsDeleted') : t('security.theKeyOfWhoIsDeleted', { who }));
    } catch (e) {
      leave(k);
      toasts.error(e);
    }
  }
</script>

{#snippet line(k: Key, s: Standing)}
  <button type="button" class="key" onclick={() => show(k)}>
    <span class="who"><b class="ellipsis">{ownerOf(k)}</b><span class="ellipsis">{k.emails.join(', ')}{#if rivals(k, all).length}, {t('security.createdDate', { date: day(k.created) })}{/if}</span></span>
    <span class="kind">{schemeName(k)}</span>
    <span class={['standing', s.tone]}><Icon name={s.icon} size={15} /><span>{s.text}</span></span>
    <Icon name="right" size={16} />
  </button>
{/snippet}

<Section title={t('security.encryption')} text={t('security.withAKeyYouCanSign2')}>
  {#snippet actions()}<button type="button" class="btn" onclick={() => (open = { what: 'import' })}>{t('security.importAKey')}</button>{/snippet}
  <LoadError what={t('security.yourKeys')} of={keys} />
  {#if fresh}
    <Notice icon="key">{t('security.theKeyForEmailIsReady', { email: fresh.emails[0] })}
      {#snippet actions()}<button type="button" onclick={() => { if (fresh) open = { what: 'backup', key: fresh }; }}>{t('security.saveABackup')}</button><button type="button" onclick={() => (fresh = null)}>{t('common.later')}</button>{/snippet}
    </Notice>
  {/if}
  {#if keys.value}
    <div class="group">
      <header><h3>{t('security.yourKeys')}</h3>{#if keyless.length}<button type="button" class="btn quiet" onclick={() => (open = { what: 'create' })}>{t('security.createAKey')}</button>{/if}</header>
      {#if own.length}
        <Few label={t('security.yourKeys')} items={own} key={(k) => k.fingerprint} words={(k) => `${ownerOf(k)} ${k.emails.join(' ')}`}>{#snippet row(k)}{@render line(k, mine(k))}{/snippet}</Few>
      {:else}
        <p>{t('security.noneYetOneIsMadeWhen')}</p>
      {/if}
    </div>
    <div class="group">
      <header><h3>{t('security.keysOfOthers')}</h3><button type="button" class="btn quiet" disabled={looking} onclick={lookUp}>{looking ? t('security.looking') : t('security.lookForAKey')}</button></header>
      {#if others.length}
        <Few label={t('security.keysOfOthers')} items={others} key={(k) => k.fingerprint} words={(k) => `${ownerOf(k)} ${k.emails.join(' ')}`}>{#snippet row(k)}{@render line(k, standing(k, all))}{/snippet}</Few>
      {:else}
        <p>{t('security.noneYetTheyComeAlongWith')}</p>
      {/if}
    </div>
  {/if}
  <Toggle label={t('security.lookForTheKeysOfPeople')} hint={t('security.whenYouEncryptAMessagePostrider')} checked={app.settings.key_lookup}
    onchange={(key_lookup) => attempt(app.save({ key_lookup }))} />
</Section>

{#if open?.what === 'create'}
  <CreateDialog identities={keyless} onclose={() => { if (open?.what === 'create') open = null; }} oncreate={(k) => { fresh = k; void keys.load(); }} onimport={() => (open = { what: 'import' })} />
{:else if open?.what === 'import'}
  <ImportDialog onclose={() => { if (open?.what === 'import') open = null; }} onimport={(res) => void imported(res)} />
{:else if open?.what === 'backup' && current}
  <BackupDialog key={current} onclose={() => (open = null)} onsaved={(k) => { if (same(fresh?.fingerprint ?? null, k.fingerprint)) fresh = null; }} />
{:else if open?.what === 'expiry' && current}
  <ExpiryDialog key={current} onclose={() => show(current)} onchange={() => keys.load()} />
{:else if open?.what === 'revoke' && current}
  <RevokeDialog key={current} signs={signs(current)} onclose={() => show(current)} onrevoke={() => keys.load()} />
{:else if open?.what === 'key' && current}
  {#key current.fingerprint}
    <KeyDialog key={current} {all} note={open.note} onclose={() => (open = null)} onbackup={() => (open = { what: 'backup', key: current })} ondelete={() => remove(current)}
      onexpiry={() => (open = { what: 'expiry', key: current })} onrevoke={() => (open = { what: 'revoke', key: current })} onshow={(k) => show(k)} />
  {/key}
{/if}

<style>
  .group { padding: 10px 0 12px; }
  header { display: flex; align-items: center; justify-content: space-between; min-height: 32px; }
  h3 { font-size: 13px; font-weight: 650; color: var(--text-2); }
  .group > p { padding: 8px 0; color: var(--text-3); }
  .key { display: flex; align-items: center; gap: 14px; width: calc(100% + 20px); min-height: 52px; margin: 0 -10px; padding: 6px 10px; border-radius: var(--r-1); text-align: start; }
  .key:hover { background: var(--hover); }
  .key > :global(svg:last-child) { flex: none; color: var(--text-3); }
  .who { flex: 1; min-width: 0; display: grid; line-height: 1.35; }
  .who b { font-weight: 550; }
  .who span, .kind { font-size: 12.5px; color: var(--text-3); }
  .kind { flex: none; width: 62px; }
  .standing { display: flex; align-items: center; gap: 6px; width: 216px; font-size: 12.5px; line-height: 1.3; color: var(--text-2); }
  .standing > :global(svg) { flex: none; }
  .good { color: var(--ok); }
  .warn { color: var(--warn); }
  .bad { color: var(--danger); }
  @media (max-width: 820px) { .kind { display: none; } .standing { width: 206px; } }
</style>
