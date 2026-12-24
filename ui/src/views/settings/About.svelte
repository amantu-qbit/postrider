<script lang="ts">
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import Mark from '$lib/components/Mark.svelte';
  import { rpc } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { dialogs, toasts } from '$lib/state/ui.svelte';
  import { ago, count, fileSize, fullDate, plural } from '$lib/util/format';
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
    try { await navigator.clipboard.writeText(text); toasts.show('Diagnostics copied'); } catch { await dialogs.tell('Copy this text', text); }
  }
  let licences = $state(false);
</script>

<div class="app">
  <Mark size={52} />
  <div><b>Postrider</b><span class="selectable">Version {app.version} for {systemName(app.platform)}</span></div>
</div>

<Section title="Licence" text="Postrider is free software. You can use, change and pass it on under the terms of the MIT licence or of the Apache License 2.0, whichever you prefer. It is built on the work of many others, who have terms of their own.">
  <div class="line"><button type="button" class="btn" onclick={() => (licences = true)}>Licences of the parts by others</button></div>
</Section>

<Section title="Diagnostics" text="How Postrider is doing at the moment. This helps to find out why something does not work.">
  {#snippet actions()}{#if d}<button type="button" class="btn small" onclick={copy}><Icon name="copy" size={15} />Copy</button>{/if}{/snippet}
  <LoadError what="The diagnostics" of={health} />
  {#if d}
    <dl class="selectable">
      <dt>Running for</dt><dd>{duration(d.uptime_secs)}</dd>
      <dt>Memory</dt><dd>{fileSize(d.memory_bytes)}, without this window</dd>
      <dt>On this computer</dt><dd>{plural(d.messages, 'message')} in {plural(d.threads, 'conversation')}, {fileSize(d.database_bytes + d.files_bytes)} on the disk</dd>
      <dt>Not yet on the server</dt><dd>{d.queued_operations === 0 ? 'Nothing' : `${count(d.queued_operations)} ${d.queued_operations === 1 ? 'change' : 'changes'}`}</dd>
      {#if d.problems.length}<dt>Problems found</dt><dd>Postrider had ended unexpectedly, and some of its data was not in order. “Copy” includes the details.</dd>{/if}
    </dl>
    {#each accounts as { d: a, account, status } (a.account_id)}
      <section aria-labelledby="account-{a.account_id}">
        <h3 id="account-{a.account_id}"><span class="dot" style="background:{account?.color ?? 'var(--text-3)'}"></span>{account?.name ?? 'Removed account'}</h3>
        <dl class="selectable">
          <dt>Connection</dt><dd>{connection({ d: a, account })}</dd>
          {#if account?.enabled !== false}
            {#if a.connected}<dt>New mail</dt><dd>{a.push ? 'The server announces it at once' : 'Postrider asks for it regularly'}</dd>{/if}
            <dt>Last complete check</dt><dd>{#if a.last_sync === null}None yet{:else}<span title={fullDate(a.last_sync)}>{sentence([ago(a.last_sync) || fullDate(a.last_sync)])}</span>{/if}</dd>
            {#if a.last_error ?? status?.error}<dt>Last problem</dt><dd class={{ problem: !a.connected }}>{(a.last_error ?? status?.error)?.message}</dd>{/if}
          {/if}
          <dt>The server offers</dt><dd>{abilities(a.caps) || 'Only what is needed to receive mail'}</dd>
          {#if a.caps.features.length}<dt>Protocol features</dt><dd class="mono">{a.caps.features.join(', ')}</dd>{/if}
        </dl>
      </section>
    {/each}
    <details>
      <summary>What “Copy” copies</summary>
      <p>Accounts are numbered. Names, addresses, servers and everything from your mail are left out, so you can send it to someone who helps you.</p>
      <pre class="selectable">{text}</pre>
    </details>
  {:else if !health.error}
    <p class="wait">One moment…</p>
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
