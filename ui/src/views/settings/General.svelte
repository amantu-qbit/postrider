<script lang="ts">
  import Choices from '$lib/components/form/Choices.svelte';
  import Section from '$lib/components/form/Section.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Toggle from '$lib/components/form/Toggle.svelte';
  import type { Settings } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { showKeys } from '$lib/state/keys';
  import { attempt } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { sizes, zoom } from '$lib/state/zoom.svelte';

  const s = $derived(app.settings);
  const percent = $derived(zoom.now ?? 100);
  const percents = $derived([...new Set<number>([...sizes, percent])].sort((a, b) => a - b));
  /** Takes effect at once. If it cannot be saved, the old value comes back with an explanation. */
  const save = (change: Partial<Settings>) => attempt(app.save(change));
  /** What leaves this computer can only come back from the server, which may take hours. The engine waits a few minutes before it begins. */
  const keep = (offline_days: number) => {
    const before = s.offline_days;
    const days = (n: number) => n || Infinity;
    const work = app.save({ offline_days });
    attempt(days(offline_days) >= days(before) ? work
      : offerUndo(work, 'The text of older mail will be removed from this computer', () => app.save({ offline_days: before }), 'Older mail stays on this computer'));
  };
</script>

<Section title="Appearance">
  <Setting group label="Theme">
    {#snippet children(id)}<Choices labelledby={id} value={s.theme} options={[{ value: 'system', label: 'System', icon: 'monitor' }, { value: 'light', label: 'Light', icon: 'sun' }, { value: 'dark', label: 'Dark', icon: 'moon' }]} onchange={(theme) => save({ theme })} />{/snippet}
  </Setting>
  {#if zoom.now !== null}
    <Setting label="Size" hint="Of text, buttons and messages. Also with {showKeys('Mod+Plus')} and {showKeys('Mod+Minus')}, everywhere.">
      {#snippet children(id)}<Select {id} value={percent} options={percents.map((value) => ({ value, label: `${value}%` }))} onchange={(value) => zoom.set(value)} />{/snippet}
    </Setting>
  {/if}
  <Setting group label="Density" hint="Comfortable also shows attachments in the list.">
    {#snippet children(id)}<Choices labelledby={id} value={s.density} options={[{ value: 'comfortable', label: 'Comfortable' }, { value: 'default', label: 'Default' }, { value: 'compact', label: 'Compact' }]} onchange={(density) => save({ density })} />{/snippet}
  </Setting>
  <Setting group label="Reading pane" hint="Where a conversation opens.">
    {#snippet children(id)}<Choices labelledby={id} value={s.reading_pane} options={[{ value: 'off', label: 'Instead of the list' }, { value: 'right', label: 'Right of it' }, { value: 'bottom', label: 'Below it' }]} onchange={(reading_pane) => save({ reading_pane })} />{/snippet}
  </Setting>
</Section>

<Section title="Reading">
  <Toggle label="Group messages into conversations" checked={s.conversations} onchange={(conversations) => save({ conversations })} />
  <Toggle label="Sort the inbox into tabs" hint="Promotions, updates and so on get tabs of their own. This is decided on your device; no mail leaves it." checked={s.category_tabs} onchange={(category_tabs) => save({ category_tabs })} />
  <Setting label="Mark as read" hint="When a message that you opened counts as read.">
    {#snippet children(id)}<Select {id} value={s.mark_read_after} options={[{ value: 0, label: 'At once' }, { value: 3, label: 'After 3 seconds' }, { value: 10, label: 'After 10 seconds' }, { value: -1, label: 'Only when I say so' }]} onchange={(mark_read_after) => save({ mark_read_after })} />{/snippet}
  </Setting>
  <Setting label="After archiving or deleting" hint="Where to go when an open conversation leaves the list.">
    {#snippet children(id)}<Select {id} value={s.after_archive} options={[{ value: 'list', label: 'Back to the list' }, { value: 'older', label: 'To the next older conversation' }, { value: 'newer', label: 'To the next newer conversation' }]} onchange={(after_archive) => save({ after_archive })} />{/snippet}
  </Setting>
</Section>

<Section title="On this computer">
  <Setting label="Keep for offline use" hint="How far back the text of your mail is stored here, encrypted. Older mail is listed, found and loaded when you open it.">
    {#snippet children(id)}<Select {id} value={s.offline_days} options={[{ value: 30, label: 'The last 30 days' }, { value: 90, label: 'The last 3 months' }, { value: 365, label: 'The last year' }, { value: 0, label: 'Everything' }]} onchange={keep} />{/snippet}
  </Setting>
  {#if app.platform !== 'web'}
    <Toggle label="Keep running when the window is closed" hint="New mail is announced and scheduled messages are sent while Postrider waits in the tray, with the window’s memory freed." checked={s.close_to_tray} onchange={(close_to_tray) => save({ close_to_tray })} />
    <Toggle label="Start when you log in" checked={s.launch_at_login} onchange={(launch_at_login) => save({ launch_at_login })} />
  {/if}
</Section>
