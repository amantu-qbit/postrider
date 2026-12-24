<script lang="ts">
  import { rpc } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { explainDamage } from '$lib/state/damage';
  import { router } from '$lib/state/router.svelte';
  import { toasts } from '$lib/state/ui.svelte';
  import { programOf } from '$lib/util/bridge';
  import { damaged, lineOf } from '$lib/util/syncline';
  import Icon from './Icon.svelte';

  let { narrow }: { narrow: boolean } = $props();
  let busy = $state(false);

  async function sync(): Promise<void> {
    busy = true;
    try { await rpc('accounts.sync_now', { account_id: null }); } catch (e) { toasts.error(e); }
    setTimeout(() => (busy = false), 500);
  }
  const line = $derived(app.damaged ? damaged : lineOf(app.active.map((a) => ({ name: a.name, status: app.sync.get(a.id), announces: a.caps.push, program: programOf(a) })), busy));
  function run(): void {
    const to = line.action;
    if (to?.account !== undefined) router.putRight(to.account);
    else if (to?.to === 'damage') void explainDamage();
    else if (to) void sync();
  }
</script>

<div class={['line', line.tone, { narrow }]} role="status">
  {#if narrow}
    <button type="button" class={['only', { spin: line.spin }]} title={line.text} aria-label={line.text} onclick={run}><Icon name={line.icon} size={18} /></button>
    {@render bar()}
  {:else}
    <span class={['icon', { spin: line.spin }]}><Icon name={line.icon} size={15} /></span>
    <span class={['text', { ellipsis: !line.tone }]} title={line.text}>{line.text}</span>
    {#if line.action}<button type="button" onclick={run}>{line.action.label}</button>{/if}
    {@render bar()}
  {/if}
</div>

{#snippet bar()}{#if line.progress !== undefined}<span class="bar"><span style="width:{Math.min(100, line.progress * 100)}%"></span></span>{/if}{/snippet}

<style>
  .line { position: relative; display: flex; align-items: center; gap: 8px; min-height: 40px; padding-block: 5px; padding-inline: 24px 8px; font-size: 12.5px; color: var(--text-3); border-top: 1px solid var(--line); }
  .warn { color: var(--warn); }
  .error { color: var(--danger); }
  .text { flex: 1; }
  /* What is wrong has to be readable without pointing at it. */
  .warn .text, .error .text { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 3; line-clamp: 3; overflow: hidden; line-height: 1.35; overflow-wrap: anywhere; }
  .line:not(.narrow) button { height: 26px; padding: 0 8px; border-radius: var(--r-1); color: var(--accent); font-weight: 600; }
  /* While it cannot be seen it takes no room from the text, and then it lies over the end of it. */
  .line:not(.warn, .error) button:not(.only) { position: absolute; inset-inline-end: 8px; background: var(--bg); }
  .line:not(.warn, .error, :hover, :focus-within) button:not(.only) { opacity: 0; }
  button:hover { background: var(--hover); }
  .line:not(.warn, .error) button:not(.only):hover { background: var(--hover); }
  .narrow { justify-content: center; padding: 4px 0; }
  .only { display: grid; place-items: center; width: 44px; height: 36px; border-radius: var(--r-2); }
  .spin :global(svg) { animation: spin 0.9s linear infinite; }
  .bar { position: absolute; inset-inline-start: 24px; inset-inline-end: 16px; bottom: 2px; height: 3px; border-radius: 2px; background: var(--press); overflow: hidden; }
  .narrow .bar { inset-inline-start: 14px; inset-inline-end: 14px; }
  .bar span { display: block; height: 100%; border-radius: 2px; background: var(--accent); transition: width 0.3s var(--ease); }
  @keyframes spin { to { transform: rotate(360deg); } }
</style>
