<script lang="ts">
  import { rpc, type Address, type Invite, type InviteResponse } from '$lib/ipc/client';
  import { openAttachment } from '$lib/state/attachments';
  import { openLink } from '$lib/state/links';
  import { toasts } from '$lib/state/ui.svelte';
  import { sameAddress } from '$lib/util/address';
  import { once } from '$lib/util/events';
  import { dayNumber, fmt } from '$lib/util/format';
  import { when } from '$lib/util/invite';
  import { called, visible } from '$lib/util/visible';
  import { onDestroy } from 'svelte';
  import Icon from './Icon.svelte';

  /**
   * `from`: who sent the message it came with. `later`: the organiser has written about the event again, so nobody should
   * answer this, or put it into a calendar.
   */
  let { message_id, invite, from, later = null }: { message_id: number; invite: Invite; from: Address[]; later?: { cancelled: boolean; show: () => void } | null } = $props();

  let gone = false;
  onDestroy(() => (gone = true));
  let sending = $state<InviteResponse | null>(null);
  /** The user's answer: at once when it is on its way, and what others know of it when they say so. */
  let mine = $derived(invite.my_response);
  const cancelled = $derived(invite.method.toUpperCase() === 'CANCEL');
  /** Anything else is only to be known: that it is called off, what somebody has answered, an event in a file. */
  const asks = $derived(invite.method.toUpperCase() === 'REQUEST' && !later);
  const answers = $derived(invite.method.toUpperCase() === 'REPLY');
  const event = $derived(when(invite));
  const past = $derived(event.over);
  const start = $derived(event.start);
  const { organizer } = $derived(invite);
  /** Anyone can send a message about somebody else's event. */
  const foreign = $derived(organizer !== null && !from.some((a) => sameAddress(a.email, organizer.email)));

  async function answer(response: InviteResponse): Promise<void> {
    const who = organizer === null ? 'The organiser' : called(organizer);
    sending = response;
    try {
      await rpc('messages.respond_invite', { message_id, response, comment: null });
      if (!gone) mine = response;
      toasts.show(`${who} will be told: ${words[response].toLowerCase()}`);
    } catch (e) {
      toasts.error(e);
    }
    sending = null;
  }
  const words: Record<InviteResponse, string> = { accepted: 'Yes', tentative: 'Maybe', declined: 'No' };
  const tally = $derived((['accepted', 'tentative', 'declined'] as const).map((r) => ({ r, n: invite.attendees.filter((a) => a.response === r).length })).filter((x) => x.n > 0).map(({ r, n }) => `${n} ${words[r].toLowerCase()}`).join(', '));
</script>

<section class={{ cancelled }} aria-label="Invitation">
  <div class="date" aria-hidden="true"><span>{fmt({ month: 'short' }).format(start)}</span><b class="num">{dayNumber(start)}</b><span>{fmt({ weekday: 'short' }).format(start)}</span></div>
  <div class="body">
    <h3 dir="auto">{cancelled ? 'Cancelled: ' : ''}{visible(invite.title) || 'Untitled event'}</h3>
    <p>{event.text}</p>
    {#if invite.location}
      {const url = $derived(/^https?:\/\/\S+$/.exec(invite.location.trim())?.[0])}
      <p><Icon name="pin" size={15} />{#if url}<button type="button" class="link ellipsis" onclick={() => openLink(url)}>{url}</button>{:else}<span class="selectable" dir="auto">{visible(invite.location)}</span>{/if}</p>
    {/if}
    {#if organizer}
      <p class={{ foreign: foreign && cancelled }}><Icon name={foreign && cancelled ? 'warning' : 'user'} size={15} />
        <span class="selectable">{asks ? 'Your answer goes to' : 'Organiser'}: <bdi>{called(organizer)}</bdi>{#if called(organizer) !== visible(organizer.email)}{' '}&lt;{visible(organizer.email)}&gt;{/if}{#if foreign && asks}, who did not send this message{:else if foreign && cancelled}. They did not send this message, so ask them before you rely on it.{/if}</span>
      </p>
    {/if}
    {#if answers}
      {#each invite.attendees as a, i (i)}<p><Icon name="users" size={15} /><span><bdi>{called(a.address)}</bdi> {a.response ? `answered: ${words[a.response]}` : 'has not decided yet'}</span></p>{/each}
    {:else if invite.attendees.length > 0}
      <p title={invite.attendees.map((a) => `${called(a.address)}${a.response ? ` (${words[a.response].toLowerCase()})` : ''}`).join('\n')}><Icon name="users" size={15} />{invite.attendees.length} invited{tally ? `: ${tally}` : ''}</p>
    {/if}
    <div class="answer">
      {#if later}
        <span>{later.cancelled ? 'This event was called off later.' : 'This invitation was changed later.'}</span>
        <button type="button" class="btn" onclick={later.show}>{later.cancelled ? 'Show the message' : 'Show the new one'}</button>
      {:else if asks}
        <span>{past ? 'This event is over.' : organizer ? 'Going?' : 'It names nobody who could be told whether you come.'}</span>
        {#if !past && organizer}
          <div class="choices" role="group" aria-label="Your answer">
            {#each ['accepted', 'tentative', 'declined'] as const as r (r)}
              <button type="button" class={['btn', { chosen: mine === r }]} aria-pressed={mine === r} disabled={sending !== null} onclick={() => answer(r)}>{#if mine === r}<Icon name="check" size={15} />{/if}{words[r]}</button>
            {/each}
          </div>
        {/if}
      {/if}
      {#if invite.part !== null && !later}{const part = $derived(invite.part)}<button type="button" class="calendar" onclick={once(() => openAttachment({ message_id, part, name: 'invitation' }))}>Open in calendar</button>{/if}
    </div>
  </div>
</section>

<style>
  section { display: flex; gap: 18px; margin-bottom: 16px; padding: 16px; border: 1px solid var(--line-2); border-radius: 14px; }
  .date { display: grid; align-content: center; justify-items: center; flex: none; width: 66px; height: 74px; border-radius: 10px; background: var(--soft); color: var(--on-soft); font-size: 11.5px; line-height: 1.3; }
  .date b { font-size: 25px; font-weight: 650; line-height: 1.1; }
  .body { min-width: 0; display: grid; gap: 3px; }
  h3 { font-size: 15.5px; font-weight: 650; }
  h3, p { overflow-wrap: anywhere; }
  p { display: flex; align-items: baseline; gap: 7px; min-width: 0; color: var(--text-2); }
  p > :global(svg) { flex: none; transform: translateY(2.5px); }
  p > * { min-width: 0; }
  .foreign { color: var(--danger); }
  .link { color: var(--accent); text-decoration: underline; text-underline-offset: 2px; }
  .answer { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 10px; }
  .answer span { margin-right: 4px; font-weight: 600; }
  .choices { display: flex; flex-wrap: wrap; gap: 8px; }
  .calendar { height: 32px; padding: 0 10px; border-radius: 8px; color: var(--accent); font-weight: 600; }
  .calendar:first-child { margin-left: -10px; }
  .calendar:hover { background: var(--hover); }
  .chosen { background: var(--soft); border-color: transparent; color: var(--on-soft); }
  .cancelled .date { background: var(--danger-soft); color: var(--danger); }
  .cancelled h3 { text-decoration: line-through; text-decoration-thickness: 1px; }
  @container conversation (max-width: 460px) { section { gap: 12px; padding: 12px; } .date { width: 52px; height: 66px; } }
</style>
