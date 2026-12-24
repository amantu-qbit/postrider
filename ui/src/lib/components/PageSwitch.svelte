<script lang="ts">
  // Between the mail and the calendar. It stays small: most of the time one is in the right place.
  import { t } from '$lib/i18n/i18n.svelte';
  import { backToMail } from '$lib/state/nav';
  import { router } from '$lib/state/router.svelte';
  import Icon from './Icon.svelte';

  let { narrow, ongo }: { narrow: boolean; ongo: () => void } = $props();
  const calendar = $derived(router.route.page === 'calendar');
</script>

<nav class={{ narrow }} aria-label={t('calendar.mailOrCalendar')}>
  <button type="button" class={{ on: !calendar }} aria-current={calendar ? undefined : 'true'} title={narrow ? t('calendar.mail') : undefined} onclick={() => { if (calendar) backToMail(); ongo(); }}><Icon name="inbox" size={17} /><span class={{ 'visually-hidden': narrow }}>{t('calendar.mail')}</span></button>
  <button type="button" class={{ on: calendar }} aria-current={calendar ? 'true' : undefined} title={narrow ? t('calendar.calendar') : undefined} onclick={() => { router.openCalendar(); ongo(); }}><Icon name="calendar" size={17} /><span class={{ 'visually-hidden': narrow }}>{t('calendar.calendar')}</span></button>
</nav>

<style>
  nav { display: flex; gap: 2px; flex: none; margin: 8px 10px; padding: 3px; border-radius: var(--r-2); background: var(--sunken); }
  .narrow { flex-direction: column; align-self: center; margin-inline: 0; }
  button { flex: 1; display: flex; align-items: center; justify-content: center; gap: 8px; min-height: 30px; border-radius: var(--r-1); color: var(--text-2); font-size: 13px; }
  .narrow button { width: 42px; min-height: 34px; }
  button:hover:not(.on) { color: var(--text); }
  .on { background: var(--surface); color: var(--text); font-weight: 600; box-shadow: var(--shadow-1); }
</style>
