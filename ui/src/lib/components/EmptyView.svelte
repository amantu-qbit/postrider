<script lang="ts">
  import type { Coverage, View } from '$lib/ipc/client';
  import { roleOf } from '$lib/state/nav';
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
    if (error) return { icon: 'warning', title: 'This list could not be loaded', text: error };
    if (queryError) return { icon: 'search', title: 'This search is not clear', text: sentence(queryError) };
    const role = roleOf(view);
    // An empty list says "nothing here" only when that is known.
    if (view.type === 'search') {
      if (coverage === 'loading') return { icon: 'refresh', busy: true, title: 'Searching on the server', text: 'Nothing on this device matches.' };
      if (coverage === 'partial') return { icon: 'search', title: 'Nothing found on this device', text: problem ? `The server could not be searched. ${problem}` : 'There may be more on the server.' };
      return { icon: 'search', title: 'Nothing found', text: 'Try fewer or shorter words. Search for in:anywhere to include spam and trash.' };
    }
    if (coverage === 'loading') return { icon: 'refresh', busy: true, title: 'Fetching your mail', text: 'The newest messages appear first.' };
    if (coverage === 'partial') return { icon: 'offline', title: 'Nothing on this device yet', text: problem ?? 'The mail in here is shown as soon as the server can be reached.' };
    switch (view.type === 'role' || view.type === 'mailbox' ? role : view.type) {
      case 'inbox': return view.type === 'role' && view.category && view.category !== 'primary'
        ? { icon: view.category, title: `Nothing in ${view.category[0]!.toUpperCase()}${view.category.slice(1)}` }
        : { icon: 'inbox', title: 'All done', text: 'New mail appears here the moment it arrives.' };
      case 'starred': return { icon: 'star', title: 'No starred mail', text: 'Star what you want to find again. Press S on a conversation.' };
      case 'snoozed': return { icon: 'snooze', title: 'Nothing snoozed', text: 'Snooze mail you cannot deal with now. It comes back to the inbox at the time you choose.' };
      case 'scheduled': return { icon: 'scheduled', title: 'Nothing scheduled', text: 'Write now and let it be sent later, from the arrow next to Send.' };
      case 'outbox': return { icon: 'outbox', title: 'Everything is sent' };
      case 'drafts': return { icon: 'drafts', title: 'No drafts', text: 'What you write is saved here while you type.' };
      case 'sent': return { icon: 'sent', title: 'Nothing sent yet' };
      case 'archive': return { icon: 'archive', title: 'The archive is empty', text: 'Archived mail leaves the inbox and can still be found.' };
      case 'junk': return { icon: 'junk', title: 'No spam' };
      case 'trash': return { icon: 'trash', title: 'The trash is empty' };
      case 'important': return { icon: 'important', title: 'Nothing marked as important' };
      default: return { icon: 'folder', title: 'No mail here' };
    }
  });
</script>

<div class="empty">
  <span class={['icon', { busy: c.busy }]}><Icon name={c.icon} size={28} /></span>
  <h2>{c.title}</h2>
  {#if c.text}<p>{c.text}</p>{/if}
  {#if error || (coverage === 'partial' && !queryError)}<button type="button" class="btn" onclick={onretry}>Try again</button>
  {:else if view.type === 'search' && coverage === 'complete' && !queryError && !/\bin:anywhere\b/.test(view.query)}
    <button type="button" class="btn" onclick={() => router.openView({ ...view, query: `${view.query} in:anywhere` })}>Search spam and trash as well</button>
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
