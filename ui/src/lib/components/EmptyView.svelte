<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import type { Coverage, View } from '$lib/ipc/client';
  import { categoryName, roleOf } from '$lib/state/nav';
  import { router } from '$lib/state/router.svelte';
  import { sentence } from '$lib/util/signin';
  import Icon from './Icon.svelte';
  import type { IconName } from './icons.gen';

  interface Props {
    view: View;
    error: string | null;
    queryError: string | null;
    coverage: Coverage;
    /** Why the server could not be asked. */
    problem: string | null;
    onretry: () => void;
  }
  let { view, error, queryError, coverage, problem, onretry }: Props = $props();

  interface Content { icon: IconName; title: string; text?: string; busy?: boolean }
  const c = $derived.by((): Content => {
    if (error) return { icon: 'warning', title: t('list.thisListCouldNotBeLoaded'), text: error };
    if (queryError) return { icon: 'search', title: t('list.thisSearchIsNotClear'), text: sentence(queryError) };
    const role = roleOf(view);
    // An empty list says "nothing here" only when that is known.
    if (view.type === 'search') {
      if (coverage === 'loading') return { icon: 'refresh', busy: true, title: t('list.searchingOnTheServer'), text: t('list.nothingOnThisDeviceMatches') };
      if (coverage === 'partial') return { icon: 'search', title: t('list.nothingFoundOnThisDevice'), text: problem ? t('list.theServerCouldNotBeSearched', { why: problem }) : t('list.thereMayBeMoreOnThe') };
      return { icon: 'search', title: t('list.nothingFound'), text: t('list.tryFewerOrShorterWordsSearch') };
    }
    if (coverage === 'loading') return { icon: 'refresh', busy: true, title: t('list.fetchingYourMail'), text: t('list.theNewestMessagesAppearFirst') };
    if (coverage === 'partial') return { icon: 'offline', title: t('list.nothingOnThisDeviceYet'), text: problem ?? t('list.theMailInHereIsShown') };
    switch (view.type === 'role' || view.type === 'mailbox' ? role : view.type) {
      case 'inbox': return view.type === 'role' && view.category && view.category !== 'primary'
        ? { icon: view.category, title: t('list.nothingInPlace', { place: categoryName(view.category) }) }
        : { icon: 'inbox', title: t('list.allDone'), text: t('list.newMailAppearsHereTheMoment') };
      case 'starred': return { icon: 'star', title: t('list.noStarredMail'), text: t('list.starWhatYouWantToFind') };
      case 'snoozed': return { icon: 'snooze', title: t('list.nothingSnoozed'), text: t('list.snoozeMailYouCannotDealWith') };
      case 'scheduled': return { icon: 'scheduled', title: t('list.nothingScheduled'), text: t('list.writeNowAndLetItBe') };
      case 'outbox': return { icon: 'outbox', title: t('list.everythingIsSent') };
      case 'drafts': return { icon: 'drafts', title: t('list.noDrafts'), text: t('list.whatYouWriteIsSavedHere') };
      case 'sent': return { icon: 'sent', title: t('list.nothingSentYet') };
      case 'archive': return { icon: 'archive', title: t('list.theArchiveIsEmpty'), text: t('list.archivedMailLeavesTheInboxAnd') };
      case 'junk': return { icon: 'junk', title: t('list.noSpam') };
      case 'trash': return { icon: 'trash', title: t('list.theTrashIsEmpty') };
      case 'important': return { icon: 'important', title: t('list.nothingMarkedAsImportant') };
      default: return { icon: 'folder', title: t('list.noMailHere') };
    }
  });
</script>

<div class="empty">
  <span class={['icon', { busy: c.busy }]}><Icon name={c.icon} size={28} /></span>
  <h2>{c.title}</h2>
  {#if c.text}<p>{c.text}</p>{/if}
  {#if error || (coverage === 'partial' && !queryError)}<button type="button" class="btn" onclick={onretry}>{t('common.tryAgain')}</button>
  {:else if view.type === 'search' && coverage === 'complete' && !queryError && !/\bin:anywhere\b/.test(view.query)}
    <button type="button" class="btn" onclick={() => router.openView({ ...view, query: `${view.query} in:anywhere` })}>{t('list.searchSpamAndTrashAsWell')}</button>
  {/if}
</div>

<style>
  .empty { display: grid; justify-items: center; align-content: center; gap: 8px; height: 100%; padding: 24px; text-align: center; }
  .icon { display: grid; place-items: center; width: 64px; height: 64px; margin-bottom: 8px; border-radius: 50%; background: var(--sunken); color: var(--text-3); }
  h2 { font-size: 17px; font-weight: 600; }
  p { max-width: 44ch; color: var(--text-2); }
  .btn { margin-top: 10px; }
  .busy :global(svg) { animation: spin 1.1s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
