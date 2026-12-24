<script lang="ts">
  // What stands between the message and being stored or sent, with the ways out of it.
  import type { ApiError } from '$lib/ipc/client';
  import { composers } from '$lib/state/composer.svelte';
  import type { OpenDraft } from '$lib/state/draft.svelte';
  import { router } from '$lib/state/router.svelte';
  import { send } from '$lib/state/sending';
  import { attempt, dialogs } from '$lib/state/ui.svelte';
  import { plural } from '$lib/util/format';
  import { sentence } from '$lib/util/signin';
  import type { IconName } from '../icons.gen';
  import Notice from '../Notice.svelte';

  let { entry }: { entry: OpenDraft } = $props();
  const p = $derived(entry.protection);
  const missing = $derived(entry.draft.encrypt ? p.missing : []);
  /** The only one who has no key had one, and the engine says why it cannot be used any more. */
  const noted = $derived.by(() => {
    const c = missing.length === 1 ? p.checks.get(missing[0]!.email.toLowerCase()) : undefined;
    return c && !c.pgp && !c.smime ? c.note : null;
  });
  /** It will be encrypted, but it is not certain that this is with the right keys. */
  let settled = $state.raw<readonly string[]>([]);
  const doubts = $derived(entry.draft.encrypt && missing.length === 0 ? p.notes.filter((n) => !settled.includes(n.email + n.note)) : []);
  const looking = $derived(missing.some((a) => p.search.get(a.email) === 'looking'));
  const nowhere = $derived(missing.length > 0 && missing.every((a) => typeof p.search.get(a.email) === 'object'));
  /** It was to be sent, and this is why it is still here. Wrong recipients are pointed out next to them. */
  const complaint = $derived.by((): { icon: IconName; text: string; detail?: string; kind?: ApiError['kind'] } | null => {
    const c = entry.complaint;
    if (c?.at === 'keys') return p.objection && { icon: 'key', ...p.objection };
    return c && c.at !== 'recipients' ? { icon: c.at === 'files' ? 'attach' : 'warning', ...c } : null;
  });
  const keys = $derived(entry.complaint?.at === 'keys');
  /** Something that was encrypted is in the message while encryption is off. */
  const leak = $derived(keys && !entry.draft.encrypt && (p.secret || p.refused !== null));
  const keyless = $derived(keys && (entry.draft.encrypt || entry.draft.sign) && !p.own(entry.draft.scheme));

  function removeQuote(): void {
    entry.change({ quote_html: null });
    entry.complaint = null;
  }
  async function sendOpen(): Promise<void> {
    // Deciding settles the complaint as well.
    const stopped = keys;
    if ((await p.open()) && stopped) void send(entry);
  }
</script>

{#if entry.conflict}
  <Notice icon="warning" tone="warn">
    {#if entry.conflict === 'gone'}<b>This draft was continued, sent or discarded somewhere else.</b> What you see here is only in this window.
    {:else}<b>This draft was changed on another device.</b> Which version do you want to go on with? Yours keeps the other one as a second draft.{/if}
    {#snippet actions()}
      <button type="button" onclick={() => void entry.keepMine()}>{entry.conflict === 'gone' ? 'Keep it' : 'Mine'}</button>
      <button type="button" onclick={() => attempt(entry.conflict === 'gone' ? composers.discard(entry) : composers.takeOther(entry))}>{entry.conflict === 'gone' ? 'Discard it' : 'The other one'}</button>
    {/snippet}
  </Notice>
{:else if entry.failure}
  <Notice icon="warning" tone="danger"><b>Not saved.</b> {sentence(entry.failure.message)} What you write is only in this window until it works.
    {#snippet actions()}
      <!-- Not disabled while it is busy: that would take the keyboard away from it. -->
      <button type="button" aria-disabled={entry.status === 'saving'} onclick={() => { if (entry.status !== 'saving') entry.retry(); }}>Try again</button>
      {#if entry.failure?.detail}<button type="button" onclick={() => void dialogs.details(entry.failure!)}>Details</button>{/if}
    {/snippet}
  </Notice>
{:else if entry.kept}
  <Notice icon="info" tone="info">
    {#if entry.kept === 'gone'}<b>This draft was continued, sent or discarded somewhere else.</b> What you wrote here is saved as a new one.
    {:else}<b>This draft was changed on another device, too.</b> Both versions are in Drafts, and this is yours.{/if}
    {#snippet actions()}<button type="button" onclick={() => { entry.kept = null; entry.focusText(); }}>Close</button>{/snippet}
  </Notice>
{/if}

{#if missing.length > 0}
  <Notice icon="key" tone={keys ? 'danger' : 'warn'}>{keys ? 'Not sent. ' : ''}
    {#if noted}<b>This message cannot be encrypted for {missing[0]!.email}.</b> {sentence(noted)}
    {:else}{#if missing.length === 1}<b>{missing[0]!.email} has no key</b>{:else}<b>{plural(missing.length, 'recipient')} have no key that can be used</b> ({missing.map((a) => a.email).slice(0, 3).join(', ')}{missing.length > 3 ? ', …' : ''}){/if}, so this message cannot be encrypted for {missing.length === 1 ? 'this address' : 'them'}.{/if}{nowhere ? ` ${missing.length === 1 ? 'Their provider does' : 'Their providers do'} not know one either.` : ''}
    {#snippet actions()}
      {#if noted}<button type="button" onclick={() => router.keysOf(missing[0]!.email)}>Show the key</button>{/if}
      {#if !nowhere}<button type="button" aria-disabled={looking} onclick={() => { if (!looking) void p.find(missing.map((a) => a.email)); }}>{looking ? 'Looking…' : missing.length === 1 ? 'Look up the key' : 'Look up the keys'}</button>{/if}
      <button type="button" onclick={() => p.dropMissing()}>{missing.length === 1 ? 'Remove the address' : 'Remove them'}</button>
      {#if !p.secret}<button type="button" onclick={sendOpen}>{keys ? 'Send unencrypted' : 'Do not encrypt'}</button>{:else if entry.draft.quote_html !== null}<button type="button" onclick={removeQuote}>Remove the original</button>{/if}
    {/snippet}
  </Notice>
{/if}
{#if doubts.length > 0}
  <Notice icon="key" tone="info">
    {#if doubts.length === 1}<b>{doubts[0]!.email}:</b> {sentence(doubts[0]!.note)}
    {:else}<b>{plural(doubts.length, 'recipient')}</b> have more than one key, and it is not certain which are right.{/if}
    {#snippet actions()}
      {#if doubts.length === 1}<button type="button" onclick={() => router.keysOf(doubts[0]!.email)}>Compare the keys</button>
      {:else}<button type="button" onclick={() => entry.handle?.lock()}>Show them</button>{/if}
      <button type="button" onclick={() => { settled = [...settled, ...doubts.map((n) => n.email + n.note)]; entry.focusText(); }}>Close</button>
    {/snippet}
  </Notice>
{/if}
{#if complaint && !(keys && missing.length > 0)}
  <Notice icon={complaint.icon} tone="danger">{complaint.text}
    {#snippet actions()}
      {#if leak}
        <button type="button" onclick={() => { p.decide({ encrypt: true }); entry.complaint = null; }}>Encrypt</button>
        {#if entry.draft.quote_html !== null}<button type="button" onclick={removeQuote}>Remove the original</button>{/if}
      {:else if keys && p.unsure}
        <button type="button" onclick={() => void send(entry)}>Try again</button>
        <button type="button" onclick={sendOpen}>Send unencrypted</button>
      {:else if keyless}
        {#if entry.draft.scheme === 'smime'}<button type="button" onclick={() => router.settings('security')}>Import a certificate</button>
        {:else}<button type="button" onclick={() => entry.handle?.lock()}>Create a key…</button>{/if}
      {/if}
      {#if complaint.detail}<button type="button" onclick={() => void dialogs.details(complaint)}>Details</button>{/if}
      {#if !leak}<button type="button" onclick={() => (entry.complaint = null)}>Close</button>{/if}
    {/snippet}
  </Notice>
{/if}

<style>
  button[aria-disabled='true'] { opacity: 0.55; }
</style>
