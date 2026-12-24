<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // One account: what it is, how it is doing, and the button that helps if something is wrong.
  import { secretName } from '$lib/util/signin';
  import Modal from '$lib/components/form/Modal.svelte';
  import Switch from '$lib/components/form/Switch.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { rpc, type Account, type CertificateProblem } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { refused } from '$lib/state/outbox';
  import { router } from '$lib/state/router.svelte';
  import { attempt, dialogs, toasts } from '$lib/state/ui.svelte';
  import { replaced } from '$lib/util/bridge';
  import { judge } from '$lib/util/certificate';
  import { fileSize } from '$lib/util/format';
  import { tick, untrack } from 'svelte';
  import AccountDetails from './AccountDetails.svelte';
  import CertificateForm from './CertificateForm.svelte';
  import { change } from './change';
  import { inWords } from './servers';
  import { fixName, stateOf, type Fix } from './status';

  /** `now` is for "2 minutes ago", which has to become 3. */
  let { account, open, now, ontoggle }: { account: Account; open: boolean; now: number; ontoggle: () => Promise<void> } = $props();
  const uid = $props.id();
  const id = $derived(account.id);
  const unsent = $derived(app.outbox.find((o) => o.account_id === id && refused(o)));
  const how = $derived(stateOf(account, app.sync.get(account.id), now, app.settings.proxy !== null, unsent?.error));

  async function toggle(e: MouseEvent & { currentTarget: HTMLElement }): Promise<void> {
    const header = e.currentTarget.closest('header')!;
    await ontoggle();
    await tick();
    // Closing the details of an account above has moved this one up, perhaps out of sight.
    header.scrollIntoView({ block: 'nearest' });
  }

  let asked = $state(false);
  async function sync(): Promise<void> {
    if (asked) return;
    asked = true;
    try { await rpc('accounts.sync_now', { account_id: id }); } catch (e) { toasts.error(e); }
    asked = false;
  }

  // ── Storage. Only a fact at the side: if it cannot be had, it is simply not there. ──

  const countable = $derived(account.caps.quota && account.enabled);
  const quota = loaded(async () => (countable ? rpc('accounts.quota', { account_id: id }) : null));
  const used = $derived(quota.value && quota.value.limit > 0 ? { ...quota.value, part: Math.min(1, quota.value.used / quota.value.limit) } : null);

  // ── What helps ──

  let window = $state.raw<Exclude<Fix, 'retry'> | null>(null);
  let certificate = $state.raw<CertificateProblem | null>(null);
  function fix(what: Fix): void {
    if (what === 'retry') return void sync();
    certificate = how.problem?.error.certificate ?? null;
    window = what;
  }
  const close = () => (window = null);
  // Whoever comes from the line below the mailboxes has said already that something is to be done about it.
  let card: HTMLElement;
  $effect(() => {
    if (router.troubled !== id) return;
    router.troubled = null;
    card.scrollIntoView({ block: 'nearest' });
    untrack(() => { if (how.problem) fix(how.problem.fixes[0]!); });
  });
  function trust(c: CertificateProblem): void {
    close();
    attempt(rpc('accounts.trust_certificate', { host: c.host, port: c.port, sha256: c.sha256, trusted: true }).then(sync));
  }
</script>

<article class={{ off: !account.enabled }} aria-labelledby={uid} bind:this={card}>
  <header>
    <span class="dot" style="background:{account.color}"></span>
    <div class="who">
      <h2 id={uid} class="ellipsis">{account.name}</h2>
      {#if account.email !== account.name}<span class="ellipsis selectable">{account.email}</span>{/if}
    </div>
    <div class="tools">
      <IconButton icon="refresh" label={t('accounts.checkNameForMailNow', { name: account.name })} spin={account.enabled && (asked || how.spin)} disabled={!account.enabled} onclick={sync} />
      <Switch label={t('accounts.useName', { name: account.name })} checked={account.enabled} onchange={(on) => change(account, 'enabled', on)} />
      <button type="button" class="more" aria-expanded={open} aria-controls="{uid}-details" onclick={toggle}><T k="accounts.detailsOf" values={{ account: account.name }}>{#snippet of(text: string)}<span class="visually-hidden">{text}</span>{/snippet}</T><Icon name={open ? 'up' : 'down'} size={16} /></button>
    </div>
  </header>
  <p>{inWords(account.config)}</p>

  {#if how.problem}
    {const p = $derived(how.problem)}
    <Notice icon="warning" tone={how.tone}><T k="accounts.text" values={{ title: how.text, text: engine(p.error.message) }} />
      {#snippet actions()}
        {#each p.fixes as f (f)}<button type="button" onclick={() => fix(f)}>{fixName(f, account)}</button>{/each}
        {#if p.error.detail}<button type="button" onclick={() => dialogs.tell(t('accounts.theServerSaid'), p.error.detail!)}>{t('common.details')}</button>{/if}
      {/snippet}
    </Notice>
  {:else}
    <div class="facts">
      <!-- Every step of a long download and every minute read aloud would drown everything else. -->
      <span class={['state', { spin: how.spin, good: how.icon === 'check' }]}><Icon name={how.icon} size={15} /><span><span aria-live={how.progress === undefined ? 'polite' : 'off'}>{how.text}</span>{#if how.when}{', '}{how.when}{/if}</span></span>
      {#if used}<span class={['quota num', { full: used.part >= 0.9 }]}><span class="bar"><span style="width:{used.part * 100}%"></span></span>{const room = $derived({ used: fileSize(used.used), limit: fileSize(used.limit) })}{used.part >= 1 ? t('accounts.usedOfLimitUsedFull', room) : used.part >= 0.9 ? t('accounts.usedOfLimitUsedAlmostFull', room) : t('accounts.usedOfLimitUsed', room)}</span>{/if}
    </div>
    {#if how.progress !== undefined}<div class="progress" role="progressbar" aria-label={t('accounts.olderMail')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(how.progress * 100)}><span style="width:{how.progress * 100}%"></span></div>{/if}
  {/if}

  <div id="{uid}-details">{#if open}<AccountDetails {account} onfix={fix} />{/if}</div>
</article>

{#if window === 'certificate' && certificate}
  {const c = $derived(certificate)}
  {const judged = $derived(judge(c, account.certificate_exceptions.find((x) => x.sha256 === c.sha256) ?? null, secretName(account.config.sign_in.type), replaced(c, account.certificate_exceptions)))}
  <Modal title={judged.title} onclose={close}><CertificateForm certificate={c} judgement={judged} back={t('common.cancel')} onback={close} ontrust={() => trust(c)} /></Modal>
{:else if window === 'proxy'}
  {#await import('$lib/components/account/ProxyDialog.svelte') then { default: ProxyDialog }}<ProxyDialog onclose={close} onsave={(saved) => attempt(saved)} />{/await}
{:else if window && window !== 'certificate'}
  {const mode = $derived(window)}
  {#await import('./ConnectionDialog.svelte') then { default: ConnectionDialog }}<ConnectionDialog {account} {mode} onclose={close} />{/await}
{/if}

<style>
  article { padding: 14px 0 0; scroll-margin: 28px; }
  header { display: flex; align-items: flex-start; gap: 12px; scroll-margin: 28px; }
  .dot { flex: none; width: 12px; height: 12px; margin-top: 5px; border-radius: 4px; }
  .who { flex: 1; min-width: 0; display: grid; gap: 1px; }
  h2 { font-size: 15px; font-weight: 650; }
  .who > span { color: var(--text-2); }
  p { padding-block: 2px 0; padding-inline: 24px 0; font-size: 12.5px; color: var(--text-3); overflow-wrap: anywhere; }
  .tools { display: flex; align-items: center; gap: 10px; flex: none; margin-inline-end: -10px; }
  .more { display: flex; align-items: center; gap: 5px; height: 32px; padding: 0 10px; border-radius: var(--r-1); font-weight: 550; color: var(--text-2); }
  .more:hover { background: var(--hover); color: var(--text); }
  .off h2, .off .who > span { color: var(--text-3); }
  .off .dot { opacity: 0.5; }
  .facts { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 4px 24px; padding-block: 8px 14px; padding-inline: 24px 0; font-size: 12.5px; color: var(--text-2); }
  .state { display: flex; align-items: center; gap: 8px; }
  .good > :global(svg) { color: var(--ok); }
  .spin > :global(svg) { animation: spin 0.9s linear infinite; }
  .quota { display: flex; align-items: center; gap: 10px; color: var(--text-3); }
  .bar { width: 72px; height: 5px; border-radius: 3px; background: var(--press); overflow: hidden; }
  .bar span, .progress span { display: block; height: 100%; border-radius: inherit; background: var(--accent); }
  .full { color: var(--warn); }
  .full .bar span { background: var(--warn); }
  .progress { height: 4px; margin-block: -8px 14px; margin-inline: 24px 0; border-radius: 2px; background: var(--press); overflow: hidden; }
  .progress span { transition: width 0.3s var(--ease); }
  article > :global(.notice) { margin: 10px 0 14px; }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
