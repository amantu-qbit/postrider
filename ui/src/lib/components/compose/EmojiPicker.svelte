<script lang="ts">
  import { along, t } from '$lib/i18n/i18n.svelte';
  // The keyboard stays in the search field all the time. Arrow keys move through the emoji below it.
  import { app } from '$lib/state/app.svelte';
  import { findEmoji, known, moveInGrid, sections, type Emoji, type Section } from '$lib/util/emoji';
  import { composing } from '$lib/util/events';
  import { onMount } from 'svelte';
  import Popover, { type Anchor } from '../Popover.svelte';

  let { anchor, onclose, onpick }: { anchor: Anchor; onclose: () => void; onpick: (text: string) => void } = $props();
  const COLUMNS = 9;
  const id = $props.id();
  // As they were when this was opened: they must not move under the pointer.
  const before = known(app.settings.recent_emoji ?? []);

  let text = $state('');
  let active = $state(0);
  let list: HTMLElement;
  /** What is seen first is there at once, and with it the field that takes the letters. The rest follows. */
  let complete = $state(false);
  onMount(() => { const timer = setTimeout(() => (complete = true), 50); return () => clearTimeout(timer); });
  const names: Record<string, () => string> = {
    Smileys: () => t('emoji.smileys'), People: () => t('emoji.people'), 'Animals and nature': () => t('emoji.animalsAndNature'), 'Food and drink': () => t('emoji.foodAndDrink'),
    'Travel and places': () => t('emoji.travelAndPlaces'), Activities: () => t('emoji.activities'), Objects: () => t('emoji.objects'), Symbols: () => t('emoji.symbols'), Flags: () => t('emoji.flags'),
  };
  const groups = $derived(sections.map((s): Section => ({ ...s, name: names[s.name]?.() ?? s.name })));
  const shown = $derived.by((): readonly Section[] => {
    if (text.trim() !== '') { const items = findEmoji(text); return items.length > 0 ? [{ name: t('compose.countResults', { count: items.length }), items }] : []; }
    const all = before.length > 0 ? [{ name: t('compose.usedLast'), items: before }, ...groups] : groups;
    return complete ? all : all.slice(0, 2);
  });
  const flat = $derived(shown.flatMap((s) => s.items));
  const starts = $derived(shown.map((_, i) => shown.slice(0, i).reduce((n, s) => n + s.items.length, 0)));

  function pick(e: Emoji | undefined, stay: boolean): void {
    if (!e) return;
    // Nobody has to hear of it if this fails.
    app.save({ recent_emoji: [e.text, ...(app.settings.recent_emoji ?? []).filter((text) => text !== e.text)].slice(0, COLUMNS * 2) }).catch(() => {});
    if (!stay) onclose();
    onpick(e.text);
  }
  function show(next: number): void {
    active = next;
    list.querySelector(`[data-i="${next}"]`)?.scrollIntoView({ block: 'nearest' });
  }
  function onkeydown(e: KeyboardEvent): void {
    if (composing(e)) return;
    const inText = text !== '' && (e.key === 'ArrowLeft' || e.key === 'ArrowRight') && active === 0;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || ((e.key === 'ArrowLeft' || e.key === 'ArrowRight') && !inText)) show(moveInGrid(shown.map((s) => s.items.length), active, along(e.key) as typeof e.key, COLUMNS));
    else if (e.key === 'Enter') pick(flat[active], e.shiftKey);
    else return;
    e.preventDefault();
  }
  const at = (e: Event) => { const i = (e.target as Element).closest<HTMLElement>('[data-i]')?.dataset.i; return i === undefined ? -1 : Number(i); };
</script>

<Popover {anchor} side="above" label={t('compose.emoji')} {onclose}>
  <div class="picker">
    <input bind:value={text} type="text" placeholder={t('compose.searchEmoji')} aria-label={t('compose.searchEmoji')} autocomplete="off" spellcheck="false" role="combobox" aria-expanded="true" aria-controls="{id}-list" aria-autocomplete="list"
      aria-activedescendant={flat.length > 0 ? `${id}-${active}` : undefined} data-autofocus oninput={() => { active = 0; list.scrollTop = 0; }} {onkeydown} />
    <!-- The search field has the keyboard, see above. -->
    <!-- svelte-ignore a11y_click_events_have_key_events -->
    <div bind:this={list} id="{id}-list" class="scroll list" role="listbox" tabindex="-1" aria-label={t('compose.emoji')} onmousedown={(e) => e.preventDefault()} onpointerover={(e) => { const i = at(e); if (i >= 0) active = i; }} onclick={(e) => { const i = at(e); if (i >= 0) pick(flat[i], e.shiftKey); }}>
      {#each shown as s, n (s.name)}
        <div class="section" role="group" aria-label={s.name} style="contain-intrinsic-height:auto {28 + Math.ceil(s.items.length / COLUMNS) * 36}px">
          <h3>{s.name}</h3>
          <div class="grid">
            {#each s.items as e, i (e.text)}<span id="{id}-{starts[n]! + i}" data-i={starts[n]! + i} class={{ active: starts[n]! + i === active }} role="option" aria-selected={starts[n]! + i === active} aria-label={e.name}>{e.text}</span>{/each}
          </div>
        </div>
      {:else}
        <p>{t('compose.noEmojiForText', { text: text.trim() })}</p>
      {/each}
    </div>
    <div class="name ellipsis" aria-hidden="true">{flat[active]?.name ?? ''}</div>
  </div>
</Popover>

<style>
  .picker { display: flex; flex-direction: column; width: 344px; }
  input { height: 34px; margin: 2px 2px 6px; padding: 0 12px; border: 1px solid var(--line-3); border-radius: var(--r-2); background: var(--surface); }
  /* It always has the keyboard, so a line is enough. */
  input:focus-visible { outline: none; border-color: var(--accent); }
  .list { height: 300px; }
  .section { content-visibility: auto; }
  h3 { height: 28px; padding: 6px 6px 0; font-size: 12px; font-weight: 600; color: var(--text-3); }
  .grid { display: grid; grid-template-columns: repeat(9, 36px); }
  .grid span { display: grid; place-items: center; height: 36px; border-radius: var(--r-1); font-size: 22px; line-height: 1; cursor: default; }
  .grid .active { background: var(--press); }
  p { padding: 24px 12px; text-align: center; color: var(--text-3); }
  .name { height: 26px; padding: 6px 8px 0; font-size: 12.5px; color: var(--text-2); }
</style>
