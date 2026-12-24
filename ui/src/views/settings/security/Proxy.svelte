<script lang="ts">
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
    if (await dialogs.confirm({ title: 'Stop using the proxy?', text: 'Postrider then connects directly. Your mail servers see the address of this computer, and your network sees which servers you use.', confirm: 'Connect directly' })) await change(app.save({ proxy: null }), false);
  }
</script>

<Section title="Proxy" text="Some networks only let programs out through a proxy. One like Tor also hides from your mail provider where you are. Your browser is not affected: links and sign-in pages open there, with its own settings.">
  <Setting group label="Connect through a proxy" hint={proxy ? inWords(proxy) : 'Not used. Postrider connects directly.'}>
    {#snippet children(id)}
      {#if proxy}
        <button type="button" class="btn" aria-describedby={id} disabled={asking || changing} onclick={check}>{asking ? 'Checking…' : 'Check'}</button>
        <button type="button" class="btn" aria-describedby={id} onclick={() => (editing = true)}>Change</button>
        <button type="button" class="btn" aria-describedby={id} onclick={stop}>Stop using it</button>
      {:else}
        <button type="button" class="btn" aria-describedby={id} onclick={() => (editing = true)}>Set up</button>
      {/if}
    {/snippet}
  </Setting>
  {#if checked}
    <div class="result" role="status">
      {#if changing}<p>{proxy ? 'Your accounts are connecting again, now through the proxy.' : 'Your accounts are connecting again, now directly.'}</p>
      {:else if works}<p>A mail server can be reached through it.</p>
      {:else if asking}<p>Connecting to a mail server through it.</p>{/if}
      <Failure {error} />
      <ul>
        {#each app.active as a (a.id)}
          {const how = $derived(stateOf(a, app.sync.get(a.id)))}
          <li class={how.tone}>
            <span class={{ spin: how.spin }}><Icon name={how.icon} size={16} /></span>
            <span class="text"><b>{a.name}</b>{': '}{how.text}{#if how.when}{', '}{how.when}{/if}{#if how.problem}<small>{how.problem.error.message}</small>{/if}</span>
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
