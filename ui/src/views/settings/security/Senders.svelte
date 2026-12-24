<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  // Senders the user has decided something about. The decisions are made in a message; here they are taken back.
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import { rpc, type SenderEntry } from '$lib/ipc/client';
  import { loaded } from '$lib/state/loaded.svelte';
  import { attempt } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { once } from '$lib/util/events';
  import Few from './Few.svelte';
  import SenderDialog from './SenderDialog.svelte';

  const senders = loaded(() => rpc('senders.list'), 'contacts_changed');
  let adding = $state(false);

  /** `begins`: a line, not somewhere in it. */
  const who = (e: SenderEntry, begins = false) => {
    if (!e.sender.startsWith('@')) return e.sender;
    const domain = e.sender.slice(1);
    return begins ? t('security.everyoneAtBegins', { domain }) : t('security.everyoneAt', { domain });
  };
  const sorted = $derived([...(senders.value ?? [])].filter((e) => e.blocked || e.allow_images).sort((a, b) => Number(b.blocked) - Number(a.blocked) || a.sender.localeCompare(b.sender)));

  async function decide(e: SenderEntry, on: boolean): Promise<void> {
    if (e.blocked) await rpc('senders.block', { sender: e.sender, blocked: on });
    if (e.allow_images) await rpc('senders.trust', { sender: e.sender, allow_images: on });
    await senders.load();
  }
  function remove(e: SenderEntry): Promise<void> {
    const [gone, back] = e.blocked ? [t('security.whoIsNoLongerBlocked', { who: who(e, true) }), t('security.whoIsBlockedAgain', { who: who(e, true) })]
      : [t('security.picturesFromNameAreNoLonger', { name: who(e) }), t('security.picturesFromNameAreAlwaysShown', { name: who(e) })];
    return offerUndo(decide(e, false), gone, () => decide(e, true), back);
  }
</script>

<Section title={t('security.blockedAndTrustedSenders')} text={t('security.whatYouDecidedAboutSingleSenders')}>
  {#snippet actions()}<button type="button" class="btn" onclick={() => (adding = true)}>{t('security.addASender')}</button>{/snippet}
  <LoadError what={t('security.yourDecisions')} of={senders} />
  {#if sorted.length}
    <div>
      <Few label={t('security.senders')} items={sorted} key={(e) => e.sender} words={(e) => `${who(e)} ${e.blocked ? t('security.blockedWord') : ''}`}>
        {#snippet row(e)}
          <div class="row">
            <span class="who ellipsis" title={who(e, true)}>{who(e, true)}</span>
            {#if e.blocked}<span class="what blocked"><Icon name="block" size={15} />{t('security.blocked')}</span>{:else}<span class="what"><Icon name="image" size={15} />{t('security.picturesAlwaysShown')}</span>{/if}
            <IconButton small icon="close" label={e.blocked ? t('security.unblockName', { name: who(e) }) : t('security.stopShowingPicturesFromName', { name: who(e) })} onclick={once(() => attempt(remove(e)))} />
          </div>
        {/snippet}
      </Few>
    </div>
  {:else if senders.value}
    <p class="none">{t('security.noneYetYouCanBlockA')}</p>
  {/if}
</Section>

{#if adding}<SenderDialog onclose={() => (adding = false)} onadd={() => void senders.load()} />{/if}

<style>
  .row { display: flex; align-items: center; gap: 12px; min-height: 46px; }
  .who { flex: 1; min-width: 0; }
  .what { display: flex; align-items: center; gap: 6px; flex: none; font-size: 12.5px; color: var(--text-2); }
  .blocked { color: var(--danger); }
  .none { padding: 14px 0; color: var(--text-3); }
</style>
