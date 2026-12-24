<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // The way to the mail servers.
  import ProxyDialog from '$lib/components/account/ProxyDialog.svelte';
  import Failure from '$lib/components/form/Failure.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import { rpc, RpcError } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { dialogs, toasts } from '$lib/state/ui.svelte';
  import { inWords } from '$lib/util/proxy';
  import { stateOf } from '../accounts/status';

  const proxy = $derived(app.settings.proxy);
  let editing = $state(false);

  /** How many changes are on their way. All accounts connect anew for each, and everything else can be used meanwhile. */
  let changes = $state(0);
  const changing = $derived(changes > 0);
  let asking = $state(false);
  /** It was tried, or is being tried. Until then the states of the accounts say nothing about it. */
  let checked = $state(false);
  /** Something came through it. How each account does with it is another question. */
  let works = $state(false);
  let error = $state.raw<RpcError | null>(null);

  async function change(saved: Promise<void>, tried: boolean): Promise<void> {
    changes++;
    [checked, works, error] = [true, tried, null];
    try { await saved; } catch (e) { toasts.error(e); }
    changes--;
    if (!changing) checked = proxy !== null;
  }
  async function check(): Promise<void> {
    [checked, asking, works, error] = [true, true, false, null];
    try {
      await rpc('settings.try_proxy', proxy!);
      works = true;
      await rpc('accounts.sync_now', { account_id: null });
    } catch (e) {
      error = RpcError.from(e);
    }
    asking = false;
  }
  async function stop(): Promise<void> {
    // Not something to undo: by then the servers have seen where the user is.
    if (await dialogs.confirm({ title: t('security.stopUsingTheProxy'), text: t('security.postriderThenConnectsDirectlyYour'), confirm: t('security.connectDirectly') })) await change(app.save({ proxy: null }), false);
  }
</script>

<Section title={t('security.proxy')} text={t('security.someNetworksOnlyLetProgramsOut')}>
  <Setting group label={t('security.connectThroughAProxy')} hint={proxy ? inWords(proxy) : t('security.notUsedPostriderConnectsDirectly')}>
    {#snippet children(id)}
      {#if proxy}
        <button type="button" class="btn" aria-describedby={id} disabled={asking || changing} onclick={check}>{asking ? t('security.checking') : t('security.check')}</button>
        <button type="button" class="btn" aria-describedby={id} onclick={() => (editing = true)}>{t('common.change')}</button>
        <button type="button" class="btn" aria-describedby={id} onclick={stop}>{t('security.stopUsingIt')}</button>
      {:else}
        <button type="button" class="btn" aria-describedby={id} onclick={() => (editing = true)}>{t('security.setUp')}</button>
      {/if}
    {/snippet}
  </Setting>
  {#if checked}
    <div class="result" role="status">
      {#if changing}<p>{proxy ? t('security.yourAccountsAreConnectingAgainNow') : t('security.yourAccountsAreConnectingAgainNow2')}</p>
      {:else if works}<p>{t('security.aMailServerCanBeReached')}</p>
      {:else if asking}<p>{t('security.connectingToAMailServerThrough')}</p>{/if}
      <Failure {error} />
      <ul>
        {#each app.active as a (a.id)}
          {const how = $derived(stateOf(a, app.sync.get(a.id)))}
          <li class={how.tone}>
            <span class={{ spin: how.spin }}><Icon name={how.icon} size={16} /></span>
            <span class="text"><b>{a.name}</b>{': '}{how.text}{#if how.when}{', '}{how.when}{/if}{#if how.problem}<small>{engine(how.problem.error.message)}</small>{/if}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
</Section>

{#if editing}<ProxyDialog onclose={() => (editing = false)} onsave={(saved, tried) => void change(saved, tried)} />{/if}

<style>
  .result { padding: 10px 0; }
  p { margin-bottom: 8px; color: var(--text-2); }
  ul { display: grid; gap: 8px; margin: 0; padding: 0; list-style: none; }
  li { display: flex; gap: 10px; color: var(--text-2); }
  li > span:first-child { flex: none; height: 16px; margin-top: 2px; }
  b { font-weight: 550; color: var(--text); }
  small { display: block; font-size: 12.5px; color: var(--text-2); }
  .warn { color: var(--warn); }
  .danger { color: var(--danger); }
  .spin { color: var(--accent); animation: spin 0.9s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
