<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // What stands between the message and being stored or sent, with the ways out of it.
  import type { ApiError } from '$lib/ipc/client';
  import { composers } from '$lib/state/composer.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { router } from '$lib/state/router.svelte';
  import { send } from '$lib/state/sending';
  import { attempt, dialogs } from '$lib/state/ui.svelte';
  import { sentence } from '$lib/util/signin';
  import type { IconName } from '../icons.gen';
  import Notice from '../Notice.svelte';

  let { entry }: { entry: OpenDraft } = $props();
  const p = $derived(entry.protection);
  const missing = $derived(entry.draft.encrypt ? p.missing : []);
  /** The only one who has no key had one, and the engine says why it cannot be used any more. */
  const noted = $derived.by(() => {
    const c = missing.length === 1 ? p.checks.get(missing[0]!.email.toLowerCase()) : undefined;
    return c && !c.pgp && !c.smime ? c.note : null;
  });
  /** It will be encrypted, but it is not certain that this is with the right keys. */
  let settled = $state.raw<readonly string[]>([]);
  const doubts = $derived(entry.draft.encrypt && missing.length === 0 ? p.notes.filter((n) => !settled.includes(n.email + n.note)) : []);
  const looking = $derived(missing.some((a) => p.search.get(a.email) === 'looking'));
  const nowhere = $derived(missing.length > 0 && missing.every((a) => typeof p.search.get(a.email) === 'object'));
  /** It was to be sent, and this is why it is still here. Wrong recipients are pointed out next to them. */
  const complaint = $derived.by((): { icon: IconName; text: string; detail?: string; kind?: ApiError['kind'] } | null => {
    const c = entry.complaint;
    if (c?.at === 'keys') return p.objection && { icon: 'key', ...p.objection };
    return c && c.at !== 'recipients' ? { icon: c.at === 'files' ? 'attach' : 'warning', ...c } : null;
  });
  const keys = $derived(entry.complaint?.at === 'keys');
  /** Something that was encrypted is in the message while encryption is off. */
  const leak = $derived(keys && !entry.draft.encrypt && (p.secret || p.refused !== null));
  const keyless = $derived(keys && (entry.draft.encrypt || entry.draft.sign) && !p.own(entry.draft.scheme));

  function removeQuote(): void {
    entry.change({ quote_html: null });
    entry.complaint = null;
  }
  async function sendOpen(): Promise<void> {
    // Deciding settles the complaint as well.
    const stopped = keys;
    if ((await p.open()) && stopped) void send(entry);
  }
</script>

{#if entry.conflict}
  <Notice icon="warning" tone="warn">
    {#if entry.conflict === 'gone'}<T k="compose.thisDraftWasContinuedSentOr" />
    {:else}<T k="compose.thisDraftWasChangedOnAnother" />{/if}
    {#snippet actions()}
      <button type="button" onclick={() => void entry.keepMine()}>{entry.conflict === 'gone' ? t('compose.keepIt') : t('compose.mine')}</button>
      <button type="button" onclick={() => attempt(entry.conflict === 'gone' ? composers.discard(entry) : composers.takeOther(entry))}>{entry.conflict === 'gone' ? t('compose.discardIt') : t('compose.theOtherOne')}</button>
    {/snippet}
  </Notice>
{:else if entry.failure}
  <Notice icon="warning" tone="danger"><T k="compose.notSavedWhatYouWriteIs" values={{ why: sentence(entry.failure.message) }} />
    {#snippet actions()}
      <!-- Not disabled while it is busy: that would take the keyboard away from it. -->
      <button type="button" aria-disabled={entry.status === 'saving'} onclick={() => { if (entry.status !== 'saving') entry.retry(); }}>{t('common.tryAgain')}</button>
      {#if entry.failure?.detail}<button type="button" onclick={() => void dialogs.details(entry.failure!)}>{t('common.details')}</button>{/if}
    {/snippet}
  </Notice>
{:else if entry.kept}
  <Notice icon="info" tone="info">
    {#if entry.kept === 'gone'}<T k="compose.thisDraftWasContinuedSentOr2" />
    {:else}<T k="compose.thisDraftWasChangedOnAnother2" />{/if}
    {#snippet actions()}<button type="button" onclick={() => { entry.kept = null; entry.focusText(); }}>{t('common.close')}</button>{/snippet}
  </Notice>
{/if}

{#if missing.length > 0}
  <Notice icon="key" tone={keys ? 'danger' : 'warn'}>{#if keys}{t('compose.notSent')}{' '}{/if}
    {#if noted}<T k="compose.thisMessageCannotBeEncryptedFor" values={{ email: missing[0]!.email, why: sentence(noted) }} />
    {:else}<T k="compose.countRecipientsHaveNoKeyThat" values={{ count: missing.length, email: missing[0]!.email, emails: `${missing.map((a) => a.email).slice(0, 3).join(', ')}${missing.length > 3 ? ', …' : ''}` }} />{/if}{#if nowhere}{' '}{t('compose.theirProvidersDoNotKnowOne', { count: missing.length })}{/if}
    {#snippet actions()}
      {#if noted}<button type="button" onclick={() => router.keysOf(missing[0]!.email)}>{t('compose.showTheKey')}</button>{/if}
      {#if !nowhere}<button type="button" aria-disabled={looking} onclick={() => { if (!looking) void p.find(missing.map((a) => a.email)); }}>{looking ? t('compose.looking') : t('compose.lookUpTheKeys', { count: missing.length })}</button>{/if}
      <button type="button" onclick={() => p.dropMissing()}>{t('compose.removeThem', { count: missing.length })}</button>
      {#if !p.secret}<button type="button" onclick={sendOpen}>{keys ? t('compose.sendUnencrypted') : t('compose.doNotEncrypt')}</button>{:else if entry.draft.quote_html !== null}<button type="button" onclick={removeQuote}>{t('compose.removeTheOriginal')}</button>{/if}
    {/snippet}
  </Notice>
{/if}
{#if doubts.length > 0}
  <Notice icon="key" tone="info">
    {#if doubts.length === 1}<b>{doubts[0]!.email}:</b> {sentence(doubts[0]!.note)}
    {:else}<T k="compose.countRecipientsHaveMoreThanOne" values={{ count: doubts.length }} />{/if}
    {#snippet actions()}
      {#if doubts.length === 1}<button type="button" onclick={() => router.keysOf(doubts[0]!.email)}>{t('compose.compareTheKeys')}</button>
      {:else}<button type="button" onclick={() => entry.handle?.lock()}>{t('compose.showThem')}</button>{/if}
      <button type="button" onclick={() => { settled = [...settled, ...doubts.map((n) => n.email + n.note)]; entry.focusText(); }}>{t('common.close')}</button>
    {/snippet}
  </Notice>
{/if}
{#if complaint && !(keys && missing.length > 0)}
  <Notice icon={complaint.icon} tone="danger">{complaint.text}
    {#snippet actions()}
      {#if leak}
        <button type="button" onclick={() => { p.decide({ encrypt: true }); entry.complaint = null; }}>{t('compose.encrypt')}</button>
        {#if entry.draft.quote_html !== null}<button type="button" onclick={removeQuote}>{t('compose.removeTheOriginal')}</button>{/if}
      {:else if keys && p.unsure}
        <button type="button" onclick={() => void send(entry)}>{t('common.tryAgain')}</button>
        <button type="button" onclick={sendOpen}>{t('compose.sendUnencrypted')}</button>
      {:else if keyless}
        {#if entry.draft.scheme === 'smime'}<button type="button" onclick={() => router.settings('security')}>{t('compose.importACertificate')}</button>
        {:else}<button type="button" onclick={() => entry.handle?.lock()}>{t('compose.createAKey')}</button>{/if}
      {/if}
      {#if complaint.detail}<button type="button" onclick={() => void dialogs.details(complaint)}>{t('common.details')}</button>{/if}
      {#if !leak}<button type="button" onclick={() => (entry.complaint = null)}>{t('common.close')}</button>{/if}
    {/snippet}
  </Notice>
{/if}

<style>
  button[aria-disabled='true'] { opacity: 0.55; }
</style>
