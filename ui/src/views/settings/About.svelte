<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Mark from '$lib/components/Mark.svelte';
  import { rpc } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { dialogs, toasts } from '$lib/state/ui.svelte';
  import { ago, count, fileSize, fullDate } from '$lib/util/format';
  import { sentence } from '$lib/util/rule';
  import { abilities, connection, duration, report, systemName } from './about/diagnostics';

  const health = loaded(() => rpc('app.diagnostics'), 'accounts_changed');
  $effect(() => {
    const timer = setInterval(() => { if (!document.hidden) void health.load(); }, 10_000);
    return () => clearInterval(timer);
  });
  const d = $derived(health.value);
  const accounts = $derived((d?.accounts ?? []).map((a) => ({ d: a, account: app.accountById.get(a.account_id), status: app.sync.get(a.account_id) })));
  const text = $derived(d ? report(d, accounts, app.platform, navigator.userAgent) : '');

  async function copy(): Promise<void> {
    // What was read before the click is what is shown, and so it is what is copied.
    try { await navigator.clipboard.writeText(text); toasts.show(t('about.diagnosticsCopied')); } catch { await dialogs.tell(t('about.copyThisText'), text); }
  }
  let licences = $state(false);
</script>

<div class="app">
  <Mark size={52} />
  <div><b>{t('common.postrider')}</b><span class="selectable">{t('about.versionVersionForSystem', { version: app.version, system: systemName(app.platform) })}</span></div>
</div>

<Section title={t('about.licence')} text={t('about.postriderIsFreeSoftwareYouCan')}>
  <div class="line"><button type="button" class="btn" onclick={() => (licences = true)}>{t('about.licencesOfThePartsByOthers')}</button></div>
</Section>

<Section title={t('about.diagnostics')} text={t('about.howPostriderIsDoingAtThe')}>
  {#snippet actions()}{#if d}<button type="button" class="btn small" onclick={copy}><Icon name="copy" size={15} />{t('common.copy')}</button>{/if}{/snippet}
  <LoadError what={t('about.theDiagnostics')} of={health} />
  {#if d}
    <dl class="selectable">
      <dt>{t('about.runningFor')}</dt><dd>{duration(d.uptime_secs)}</dd>
      <dt>{t('about.memory')}</dt><dd>{t('about.sizeWithoutThisWindow', { size: fileSize(d.memory_bytes) })}</dd>
      <dt>{t('about.onThisComputer')}</dt><dd>{t('about.messagesInConversationsSizeOnThe', { messages: t('about.countMessages', { count: d.messages }), conversations: t('about.countConversations', { count: d.threads }), size: fileSize(d.database_bytes + d.files_bytes) })}</dd>
      <dt>{t('about.notYetOnTheServer')}</dt><dd>{d.queued_operations === 0 ? t('about.nothing') : `${count(d.queued_operations)} ${d.queued_operations === 1 ? 'change' : 'changes'}`}</dd>
      {#if d.problems.length}<dt>{t('about.problemsFound')}</dt><dd>{t('about.postriderHadEndedUnexpectedlyAnd')}</dd>{/if}
    </dl>
    {#each accounts as { d: a, account, status } (a.account_id)}
      <section aria-labelledby="account-{a.account_id}">
        <h3 id="account-{a.account_id}"><span class="dot" style="background:{account?.color ?? 'var(--text-3)'}"></span>{account?.name ?? t('about.removedAccount')}</h3>
        <dl class="selectable">
          <dt>{t('about.connection')}</dt><dd>{connection({ d: a, account })}</dd>
          {#if account?.enabled !== false}
            {#if a.connected}<dt>{t('about.newMail')}</dt><dd>{a.push ? t('about.theServerAnnouncesItAtOnce') : t('about.postriderAsksForItRegularly')}</dd>{/if}
            <dt>{t('about.lastCompleteCheck')}</dt><dd>{#if a.last_sync === null}{t('about.noneYet')}{:else}<span title={fullDate(a.last_sync)}>{sentence([ago(a.last_sync) || fullDate(a.last_sync)])}</span>{/if}</dd>
            {#if a.last_error ?? status?.error}<dt>{t('about.lastProblem')}</dt><dd class={{ problem: !a.connected }}>{engine((a.last_error ?? status?.error)?.message ?? '')}</dd>{/if}
          {/if}
          <dt>{t('about.theServerOffers')}</dt><dd>{abilities(a.caps) || t('about.onlyWhatIsNeededToReceive')}</dd>
          {#if a.caps.features.length}<dt>{t('about.protocolFeatures')}</dt><dd class="mono">{a.caps.features.join(', ')}</dd>{/if}
        </dl>
      </section>
    {/each}
    <details>
      <summary>{t('about.whatCopyCopies')}</summary>
      <p>{t('about.accountsAreNumberedNamesAddresses')}</p>
      <pre class="selectable">{text}</pre>
    </details>
  {:else if !health.error}
    <p class="wait">{t('common.oneMoment')}</p>
  {/if}
</Section>

{#if licences}
  {#await import('./about/Licences.svelte') then { default: Licences }}<Licences onclose={() => (licences = false)} />{/await}
{/if}

<style>
  .app { display: flex; align-items: center; gap: 16px; margin: 4px 0 30px; }
  .app div { display: grid; }
  .app b { font-size: 19px; font-weight: 650; letter-spacing: -0.01em; }
  .app span { color: var(--text-2); }
  .line { padding-top: 10px; }
  section, details { padding: 14px 0; }
  h3 { display: flex; align-items: center; gap: 10px; font-weight: 650; overflow-wrap: anywhere; }
  .dot { flex: none; width: 11px; height: 11px; border-radius: 4px; }
  dl { display: grid; grid-template-columns: 168px minmax(0, 1fr); gap: 5px 16px; margin: 0; padding: 8px 0; }
  section dl { padding-bottom: 0; }
  dt { color: var(--text-3); }
  dd { margin: 0; overflow-wrap: anywhere; }
  .problem { color: var(--danger); }
  .mono { font-family: var(--mono); font-size: 12px; line-height: 1.6; }
  summary { width: max-content; font-weight: 600; color: var(--accent); }
  p { max-width: 62ch; margin: 8px 0; color: var(--text-2); }
  pre { margin: 10px 0 0; padding: 12px 14px; border-radius: var(--r-2); background: var(--sunken); font-family: var(--mono); font-size: 11.5px; line-height: 1.55; white-space: pre-wrap; overflow-wrap: anywhere; }
  .wait { color: var(--text-3); }
  @media (max-width: 720px) { dl { grid-template-columns: minmax(0, 1fr); gap: 0; } dd { margin-bottom: 8px; } }
</style>
