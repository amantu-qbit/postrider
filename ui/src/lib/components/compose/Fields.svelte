<script lang="ts">
  import { apart, t } from '$lib/i18n/i18n.svelte';
  // Who it is from, who gets it, and what it is about.
  import type { Field, OpenDraft } from '$lib/state/draft.svelte';
  import { showKeys } from '$lib/state/keys';
  import { changeSender, senders } from '$lib/state/sender';
  import { attempt, floating } from '$lib/state/ui.svelte';
  import { composing } from '$lib/util/events';
  import { formatRecipient, objection } from '$lib/util/recipients';
  import { tick } from 'svelte';
  import Icon from '../Icon.svelte';
  import { portal } from '../Popover.svelte';
  import { FIELDS, fieldName, Mover } from './mover.svelte';
  import RecipientField from './RecipientField.svelte';

  let { entry }: { entry: OpenDraft } = $props();

  const mover = new Mover(() => entry);
  const lines = $state<Partial<Record<Field, RecipientField>>>({});
  let from = $state<HTMLButtonElement>();
  let subject = $state<HTMLInputElement>();

  const draft = $derived(entry.draft);
  const all = $derived(senders());
  const others = (['cc', 'bcc'] as const);
  const used = $derived({ to: true, cc: draft.cc.length > 0 || entry.shown.cc, bcc: draft.bcc.length > 0 || entry.shown.bcc });
  /** While somebody is carried to another field, all of them are there to choose from. */
  const carrying = $derived(mover.drag !== null);
  const wrong = $derived((entry.complaint?.at === 'recipients' ? entry.complaint.text : null) ?? FIELDS.flatMap((f) => draft[f]).filter((a) => !entry.asking.has(a)).map((a) => objection(a.email)).find((o) => o !== null) ?? null);

  export async function focus(name: Field | 'from' | 'subject'): Promise<void> {
    if (name === 'subject') { entry.shown.subject = true; await tick(); subject?.focus(); return; }
    // Without the keyboard on the button, it goes back to where it was after the choice.
    if (name === 'from') { if (from) choose(from); return; }
    if (name !== 'to') entry.shown[name] = true;
    await tick();
    lines[name]?.focus();
  }
  async function moved(to: Field, email: string): Promise<void> {
    await tick();
    lines[to]?.focusOn(email);
  }
  /** The field with the address that cannot be right, or the first. */
  export const faulty = (): Field => FIELDS.find((f) => draft[f].some((a) => objection(a.email) !== null)) ?? 'to';

  function choose(anchor: Element): void {
    floating.openMenu(anchor, t('compose.from'), all.map(({ identity, account }) => ({
      label: apart(identity.name ? `${identity.name} <${identity.email}>` : identity.email), hint: account, chosen: identity.id === draft.identity_id, run: () => attempt(changeSender(entry, identity)),
    })));
  }
</script>

<div class="fields">
  {#if all.length > 1 || !entry.identity}
    <div class="line">
      <span class="name">{t('compose.from')}</span>
      <button bind:this={from} type="button" class="from" aria-label={entry.identity ? t('compose.fromEmail', { email: entry.identity.email }) : t('compose.fromNobody')} aria-haspopup="menu" title={t('compose.chooseTheSenderKeys', { keys: showKeys('Mod+Shift+f') })} onclick={(e) => choose(e.currentTarget)}>
        <span class="ellipsis">{#if entry.identity}{apart(formatRecipient({ name: entry.identity.name || null, email: entry.identity.email }))}{:else}{t('compose.chooseASender')}{/if}</span><Icon name="down" size={14} />
      </button>
    </div>
  {/if}
  {#each FIELDS as f (f)}
    {#if used[f] || carrying}
      <RecipientField bind:this={lines[f]} {entry} field={f} {mover} onmoved={moved}>
        {#snippet end()}
          {#if f === 'to'}
            <!-- They keep their place meanwhile, or the lines below would move under the pointer. -->
            {#each others.filter((o) => !used[o]) as o (o)}<button type="button" class={['more', { away: carrying }]} title={t('compose.addFieldKeys', { field: fieldName[o], keys: showKeys(`Mod+Shift+${o[0]}`) })} onclick={() => void focus(o)}>{fieldName[o]}</button>{/each}
          {/if}
        {/snippet}
      </RecipientField>
    {/if}
  {/each}
  {#if wrong}<p class="wrong" role={entry.complaint?.at === 'recipients' ? 'alert' : undefined}>{wrong}</p>{/if}
  {#if entry.shown.subject}
    <div class="line">
      <input bind:this={subject} class="subject" value={draft.subject} placeholder={t('common.subject')} aria-label={t('common.subject')} autocomplete="off" spellcheck="true" dir="auto"
        oninput={(e) => entry.change({ subject: e.currentTarget.value })} onkeydown={(e) => { if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && !composing(e)) { e.preventDefault(); entry.focusText(); } }} />
    </div>
  {/if}
</div>

<!-- Older engines measure `fixed` from the nearest container, which is the message. -->
{#if mover.drag}
  <div {@attach portal} class="ghost ellipsis" style="left:{mover.drag.x + 10}px;top:{mover.drag.y + 8}px" aria-hidden="true">{mover.drag.items.length === 1 ? (mover.drag.items[0]!.name ?? mover.drag.items[0]!.email) : t('compose.countRecipients', { count: mover.drag.items.length })}</div>
{/if}

<style>
  .line { display: flex; align-items: center; gap: 8px; min-height: 36px; border-bottom: 1px solid var(--line); }
  .name { min-width: 28px; color: var(--text-3); }
  .from { display: flex; align-items: center; gap: 6px; min-width: 0; height: 28px; margin-inline-start: -6px; padding: 0 8px; border-radius: var(--r-1); }
  .from:hover { background: var(--hover); }
  .from > :global(svg) { color: var(--text-3); }
  .more { height: 28px; padding: 0 8px; border-radius: var(--r-1); color: var(--text-3); }
  .more:hover { background: var(--hover); color: var(--text); }
  @container composer (max-width: 345px) { .more { padding: 0 5px; } }
  .away { visibility: hidden; }
  .wrong { padding: 5px 0; border-bottom: 1px solid var(--line); font-size: 12.5px; color: var(--danger); }
  .subject { flex: 1; min-width: 0; height: 36px; padding: 0; border: 0; background: none; font-weight: 550; }
  .subject::placeholder { color: var(--text-3); font-weight: 400; }
  .subject:focus-visible { outline: none; }
  .ghost { position: fixed; z-index: 70; max-width: 240px; padding: 4px 12px; border-radius: var(--r-2); background: var(--fill); color: var(--on-fill); box-shadow: var(--shadow-2); pointer-events: none; }
</style>
