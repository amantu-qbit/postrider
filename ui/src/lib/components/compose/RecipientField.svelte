<script lang="ts">
  import { along, language, t } from '$lib/i18n/i18n.svelte';
  // One line of recipients: those that are there, a field for the next one, and suggestions for it.
  // The field stands where the next one goes, which is between the others while one is being edited.
  import { rpc, type Address, type Contact } from '$lib/ipc/client';
  import type { Field, OpenDraft } from '$lib/state/draft.svelte';
  import { attempt, floating, toasts } from '$lib/state/ui.svelte';
  import { composing } from '$lib/util/events';
  import { addRecipients, formatRecipient, formatRecipients, isAddress, looksLikeList, objection, parseRecipients, sameAddress } from '$lib/util/recipients';
  import { onMount, tick, untrack, type Snippet } from 'svelte';
  import Avatar from '../Avatar.svelte';
  import Icon from '../Icon.svelte';
  import type { MenuItem } from '../Menu.svelte';
  import { FIELDS, fieldName, type Mover } from './mover.svelte';

  interface Props { entry: OpenDraft; field: Field; mover: Mover; end?: Snippet; onmoved: (to: Field, email: string) => void }
  let { entry, field, mover, end, onmoved }: Props = $props();

  let text = $state('');
  /** Where the field stands, if not behind all others. */
  let at = $state<number | null>(null);
  /** The recipient that is being edited, for changing one's mind. */
  let editing: Address | null = null;
  let picked = $state.raw<{ anchor: number; head: number } | null>(null);
  let found = $state.raw<Contact[]>([]);
  let active = $state(-1);
  let focused = $state(false);
  /** From the press on a recipient to its release. Unfolding would move the lines somebody may be aiming at. */
  let pressed = $state(false);
  /** How many are shown while the field is not in use, or all of them. */
  let cut = $state<number | null>(null);
  let width = $state(0);
  let box: HTMLDivElement;
  let input: HTMLInputElement;
  let gone = false;
  const id = $props.id();
  const MOST = 8;

  const list = $derived(entry.draft[field]);
  const place = $derived(at ?? list.length);
  const label = $derived(fieldName[field]);
  const shown = $derived(cut === null || (focused && !pressed) ? list : list.slice(0, cut));
  const from = $derived(picked ? Math.min(picked.anchor, picked.head) : -1);
  const to = $derived(picked ? Math.max(picked.anchor, picked.head) : -1);
  const over = $derived(mover.drag?.over?.field === field ? mover.drag.over.at : null);
  const keyless = $derived(new Set(entry.draft.encrypt ? entry.protection.missing.map((a) => a.email.toLowerCase()) : []));

  /** For what has to wait until the page shows what has changed. By then the whole line can be gone, with the message. */
  function soon(work: () => void): void { void tick().then(() => { if (!gone) work(); }); }
  export function focus(): void { input.focus(); }
  /** Puts the keyboard on a recipient that was just moved here. */
  export function focusOn(email: string): void {
    focused = true;
    soon(() => {
      const i = list.findIndex((a) => sameAddress(a.email, email));
      if (i >= 0) pick(i); else input.focus();
    });
  }
  onMount(() => {
    entry.commits.add(commit);
    return () => {
      gone = true;
      entry.commits.delete(commit);
      // Gone with a half-typed address in it, for example by going back.
      if (text.trim() !== '') entry.change({ [field]: addRecipients(entry.read()[field], parseRecipients(text), place) });
    };
  });

  const set = (next: Address[]) => entry.change({ [field]: next });

  // ── Typing ──

  function add(more: readonly Address[]): void {
    set(addRecipients(list, more, place));
    // With many of them the field would slip below the edge.
    soon(() => { if (focused) input.scrollIntoView({ block: 'nearest' }); });
  }
  /** What has the keyboard is being replaced by another element. That does not mean leaving the field. */
  let handing = false;
  function hand(after: () => void): void {
    handing = true;
    soon(() => { handing = false; after(); });
  }
  /** Moves the field to another place between the recipients. It is a new element there, without the keyboard. */
  function stand(where: number | null, take = document.activeElement === input): void {
    at = where;
    if (take) hand(focus);
  }
  function done(): void {
    quiet();
    text = '';
    editing = null;
    if (at !== null) stand(null);
  }
  /** Turns what is typed into recipients, right or wrong. Wrong ones can be corrected, lost ones cannot. */
  function commit(): void {
    const more = parseRecipients(text);
    if (more.length > 0) add(more);
    done();
  }
  function take(c: Contact | undefined): void {
    if (!c) return commit();
    add(withWhatIsBefore(c, text));
    done();
  }
  /** What was typed before the last comma stays, unless it is part of the name, as in "Doe, Jane". */
  function withWhatIsBefore(c: Contact, typed: string): Address[] {
    const before = parseRecipients(typed.slice(0, Math.max(typed.lastIndexOf(','), typed.lastIndexOf(';'), 0)));
    return [...before.filter((a) => a.email.includes('@') || !c.name.toLowerCase().includes(a.email.toLowerCase())), { name: c.name || null, email: c.email }];
  }
  /**
   * Whoever types faster than the suggestions arrive gets the one they would have got. Until then the
   * name stands among the recipients, and what is typed next is somebody else.
   */
  function askFor(typed: string, answer: Promise<Contact | undefined>): void {
    const name: Address = { name: null, email: typed };
    add([name]);
    done();
    entry.asking.set(name, answer.then((c) => {
      entry.asking.delete(name);
      const where = FIELDS.find((f) => entry.draft[f].includes(name));
      if (!where) return;
      const now = entry.draft[where];
      const i = now.indexOf(name);
      entry.change({ [where]: addRecipients(now.filter((a) => a !== name), c ? withWhatIsBefore(c, typed) : parseRecipients(typed), i) });
    }));
  }

  // ── Suggestions ──

  let asked = 0;
  /** The last question has no answer yet. */
  let waiting = false;
  /** Who Enter would take once it is there. */
  let best: Promise<Contact | undefined> = Promise.resolve(undefined);
  /** A complete address means itself, even if a longer one begins the same way. */
  const first = (found: readonly Contact[], q: string) => (isAddress(q) ? found.findIndex((c) => sameAddress(c.email, q)) : found.length > 0 ? 0 : -1);
  function quiet(): void {
    asked++;
    waiting = false;
    found = [];
    active = -1;
  }
  function suggest(): void {
    const mine = ++asked;
    const q = text.split(/[,;]/).at(-1)!.replace(/["<>]/g, '').trim();
    if (q === '') return quiet();
    const known = new Set([...entry.draft.to, ...entry.draft.cc, ...entry.draft.bcc].map((a) => a.email.toLowerCase()));
    waiting = true;
    const answer = rpc('contacts.suggest', { text: q, limit: MOST + Math.min(known.size, 20) }).catch(() => []).then((r) => r.filter((c) => !known.has(c.email.toLowerCase())).slice(0, MOST));
    best = answer.then((r) => r[first(r, q)]);
    void answer.then((r) => {
      // Answers can overtake each other. Only the last question counts.
      if (mine !== asked) return;
      waiting = false;
      found = r;
      active = first(r, q);
      soon(() => document.getElementById(`${id}-list`)?.scrollIntoView({ block: 'nearest' }));
    });
  }
  /** What Enter does. */
  function choose(): void {
    const typed = text.trim();
    if (typed === '') return;
    if (waiting && !typed.includes('@')) askFor(typed, best);
    else take(found[active]);
  }
  /** A comma does the same, but only if there is somebody. Otherwise it may be the one in "Doe, Jane <jane@example.org>", and the text goes on. */
  function separate(typed: string): void {
    void best.then((c) => {
      if (!c || !text.startsWith(typed) || !/^[,;]/.test(text.slice(typed.length))) return;
      text = text.slice(typed.length + 1).trimStart();
      add([{ name: c.name || null, email: c.email }]);
    });
  }

  function onkeydown(e: KeyboardEvent): void {
    if (composing(e)) return;
    const start = input.selectionStart === 0 && input.selectionEnd === 0;
    const last = input.selectionStart === text.length && input.selectionEnd === text.length;
    const mod = e.ctrlKey || e.metaKey;
    const step = (by: number) => { active = (active + by + found.length) % found.length; soon(() => document.getElementById(`${id}-${active}`)?.scrollIntoView({ block: 'nearest' })); };
    if (e.key === 'ArrowDown') { if (found.length > 0) step(1); else if (text.trim()) suggest(); else return; }
    else if (e.key === 'ArrowUp') { if (found.length > 0) step(active < 0 ? 0 : -1); else return; }
    else if (e.key === 'Enter' && !mod) choose();
    else if (e.key === 'Tab' && !e.shiftKey && text.trim() && !isAddress(text.trim()) && (waiting || active >= 0)) choose();
    else if (e.key === 'Tab' && !e.shiftKey && active >= 0 && found.length > 0) take(found[active]);
    else if ((e.key === ',' || e.key === ';') && !mod) {
      // Part of a name in quotes, or of "Doe, Jane <jane@example.org>".
      const open = (text.match(/"/g)?.length ?? 0) % 2 === 1;
      if (open) return;
      if (isAddress(parseRecipients(text).at(-1)?.email ?? '')) commit();
      else if (text.trim() === '') { /* one too many */ }
      else if (!waiting && active >= 0) choose();
      else { if (waiting && last) separate(text); return; }
    }
    else if (e.key === 'Escape') {
      if (found.length > 0) quiet();
      else if (editing) { add([editing]); done(); }
      else return;
      e.stopPropagation();
    }
    else if ((e.key === 'Backspace' || along(e.key) === 'ArrowLeft') && start && place > 0 && !e.altKey && !mod) pick(place - 1);
    else if ((e.key === 'Delete' || along(e.key) === 'ArrowRight') && last && place < list.length && !e.altKey && !mod) pick(place);
    else if (e.key.toLowerCase() === 'a' && mod && !e.shiftKey && text === '' && list.length > 0) pick(list.length - 1, 0);
    else return;
    e.preventDefault();
  }
  /** A comma no key has told about: from an input method, by voice, or filled in by another program. */
  function ended(): boolean {
    const typed = /^(.*[^\s,;])\s*[,;\uff0c\uff1b\u3001]\s*$/s.exec(text)?.[1];
    if (typed === undefined || !isAddress(parseRecipients(typed).at(-1)?.email ?? '')) return false;
    commit();
    return true;
  }
  function oninput(e: Event): void {
    if ((e as InputEvent).isComposing || !ended()) suggest();
  }
  function onpaste(e: ClipboardEvent): void {
    const pasted = e.clipboardData?.getData('text/plain') ?? '';
    if (!looksLikeList(pasted)) return;
    const inField = e.target === input;
    const whole = inField ? text.slice(0, input.selectionStart ?? 0) + pasted + text.slice(input.selectionEnd ?? 0) : pasted;
    if (inField && whole.trim() !== pasted.trim() && !/[\n,;]/.test(pasted)) return;
    e.preventDefault();
    if (!inField) at = to + 1;
    add(parseRecipients(whole));
    done();
    soon(focus);
  }

  // ── Recipients that are there ──

  const chip = (i: number) => box.querySelectorAll<HTMLElement>('[data-chip]')[i];
  const chosen = () => list.slice(from, to + 1);
  function pick(head: number, anchor = head): void {
    picked = { anchor, head };
    chip(head)?.focus();
    chip(head)?.scrollIntoView({ block: 'nearest' });
  }
  /** The line would go with the last one in it, and the keyboard or what is being corrected with the line. */
  const stay = () => { if (field !== 'to') entry.shown[field] = true; };
  function remove(): void {
    const first = from;
    stay();
    set(list.filter((_, i) => i < from || i > to));
    picked = null;
    stand(first < list.length ? first : null, true);
  }
  function edit(i: number): void {
    const a = list[i];
    if (!a) return;
    commit();
    stay();
    editing = a;
    set(list.filter((x) => x !== a));
    at = i;
    text = formatRecipient(a);
    picked = null;
    hand(() => { focus(); input.select(); });
  }
  const copy = (list: readonly Address[]) => attempt(navigator.clipboard.writeText(formatRecipients(list)).then(() => { if (list.length > 1) toasts.show(t('compose.countAddressesCopied', { count: list.length }), { seconds: 3 }); }));
  function moveTo(target: Field): void {
    const items = chosen();
    if (items.length === 0) return;
    picked = null;
    mover.move(items, field, target);
    onmoved(target, items[0]!.email);
  }
  function menu(e: MouseEvent, i: number): void {
    e.preventDefault();
    if (i < from || i > to) pick(i);
    const items = chosen();
    const one = items.length === 1 ? items[0]! : null;
    const actions: MenuItem[] = [
      ...(one ? [{ heading: one.email || t('compose.noAddress') }, { label: t('common.edit'), icon: 'edit' as const, keys: 'F2', run: () => edit(i) }] : [{ heading: t('compose.countRecipients', { count: items.length }) }]),
      { label: t('compose.copyAddresses', { count: items.length }), icon: 'copy', run: () => copy(items) },
      'separator',
      ...FIELDS.filter((f) => f !== field).map((f): MenuItem => ({ label: t('compose.moveToName', { name: fieldName[f] }), icon: 'right', run: () => moveTo(f) })),
      { label: t('common.remove'), icon: 'close', run: remove },
    ];
    floating.openMenu(chip(i)!, t('compose.recipient'), actions, 'start');
  }

  const index = (e: Event) => { const c = (e.target as Element).closest<HTMLElement>('[data-chip]'); return c ? Number(c.dataset.chip) : -1; };
  function onchipkey(e: KeyboardEvent): void {
    const i = index(e);
    if (i < 0 || !picked) return;
    const mod = e.ctrlKey || e.metaKey;
    const by = along(e.key) === 'ArrowLeft' ? -1 : along(e.key) === 'ArrowRight' ? 1 : 0;
    if (e.altKey && (e.key === 'ArrowUp' || e.key === 'ArrowDown')) {
      const next = FIELDS[FIELDS.indexOf(field) + (e.key === 'ArrowUp' ? -1 : 1)];
      if (next) moveTo(next);
    } else if (e.altKey && by !== 0) {
      const items = chosen();
      const target = by < 0 ? from - 1 : to + 2;
      if (target >= 0 && target <= list.length) {
        mover.move(items, field, field, target);
        const first = from + by;
        soon(() => pick(first + items.length - 1, first));
      }
    } else if (by !== 0 && e.shiftKey) {
      const next = Math.max(0, Math.min(list.length - 1, i + by));
      pick(next, picked.anchor);
    } else if (by !== 0) {
      const next = i + by;
      if (next < 0) { e.preventDefault(); return; }
      // The field stands between two of them, or behind the last.
      if (next >= list.length || (by > 0 ? next === place : i === place)) { picked = null; input.focus(); if (by < 0) input.setSelectionRange(text.length, text.length); }
      else pick(next);
    } else if (e.key === 'Home') pick(0, e.shiftKey ? picked.anchor : 0);
    else if (e.key === 'End') pick(list.length - 1, e.shiftKey ? picked.anchor : list.length - 1);
    else if (e.key === 'Backspace' || e.key === 'Delete') remove();
    else if (e.key === 'F2') edit(i);
    else if (mod && !e.shiftKey && e.key.toLowerCase() === 'a') pick(list.length - 1, 0);
    else if (mod && !e.shiftKey && e.key.toLowerCase() === 'c') copy(chosen());
    else if (mod && !e.shiftKey && e.key.toLowerCase() === 'x') { copy(chosen()); remove(); }
    else if (e.key === 'Escape') { picked = null; input.focus(); }
    else {
      // Whatever else is typed is the next recipient. The letter arrives in the field.
      if (e.key.length === 1 && e.key !== ' ' && !mod && !e.altKey) { picked = null; input.focus(); }
      return;
    }
    e.preventDefault();
    e.stopPropagation();
  }
  function onpointerdown(e: PointerEvent): void {
    const i = index(e);
    if (e.button !== 0 || (e.target as Element).closest('.x')) return;
    if (i < 0) {
      // Anywhere next to the recipients is a place to type, and so is the number of those that are not shown.
      if (e.target !== input) { e.preventDefault(); picked = null; input.focus(); }
      return;
    }
    e.preventDefault();
    pressed = true;
    if (e.shiftKey && picked) pick(i, picked.anchor);
    else if (i < from || i > to) pick(i);
    mover.start(e, field, chosen, () => (pressed = false));
  }

  // ── In use or not ──

  function onfocusin(e: FocusEvent): void {
    focused = true;
    const i = index(e);
    if (i < 0) picked = null;
    else if (!picked || i < from || i > to) picked = { anchor: i, head: i };
  }
  function onfocusout(e: FocusEvent): void {
    // Another window, or the menu of a recipient, which gives the keyboard back.
    if (handing || !document.hasFocus() || floating.menu !== null) return;
    if (e.relatedTarget instanceof Node && box.contains(e.relatedTarget)) return;
    focused = false;
    picked = null;
    commit();
  }

  /** Two lines are enough to see who it goes to. The rest is counted. */
  async function measure(): Promise<void> {
    cut = null;
    if (list.length < 4) return;
    await tick();
    const chips = [...box.querySelectorAll('.chip')].map((c) => c.getBoundingClientRect());
    const first = chips[0];
    if (!first || first.height === 0) return;
    let n = chips.findIndex((c) => c.top > first.top + first.height * 1.8);
    if (n < 0) return;
    // Room for the number behind them.
    const edge = box.getBoundingClientRect(), outside = (c: DOMRect) => (language.rtl ? c.left < edge.left + 110 : c.right > edge.right - 110);
    while (n > 1 && outside(chips[n - 1]!)) n--;
    cut = n;
  }
  $effect(() => {
    void list;
    void width;
    if (!focused) untrack(() => void measure());
  });
</script>

<div class={['recipients', { over: over !== null }]} data-recipients="{entry.key} {field}">
  <label for="{id}-in">{label}</label>
  <!-- Shown behind the recipients, but in front of them for the keyboard: Tab leads from one line to the next. -->
  {#if end}<div class="end">{@render end()}</div>{/if}
  <!-- The field and the recipients in it take the keys. This only collects what happens in them. -->
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div bind:this={box} bind:clientWidth={width} class="scroll chips" onkeydown={onchipkey} {onpointerdown} {onfocusin} {onfocusout} {onpaste}
    ondblclick={(e) => { const i = index(e); if (i >= 0) edit(i); }} oncontextmenu={(e) => { const i = index(e); if (i >= 0) menu(e, i); }}>
    {#snippet entryField()}
      <input bind:this={input} bind:value={text} id="{id}-in" type="text" class={{ inside: at !== null, idle: at === null && text === '' && list.length > 0 }} size={Math.max(3, Math.min(60, text.length + 2))} autocomplete="off" autocapitalize="off" spellcheck="false"
        role="combobox" aria-expanded={found.length > 0} aria-controls="{id}-list" aria-autocomplete="list" aria-activedescendant={found.length > 0 && active >= 0 ? `${id}-${active}` : undefined}
        {oninput} oncompositionend={() => soon(ended)} {onkeydown} />
    {/snippet}
    {#each shown as a, i (a)}
      {const wrong = $derived(entry.asking.has(a) ? null : objection(a.email))}
      {#if i === place}{@render entryField()}{/if}
      <span class={['chip', { wrong, keyless: keyless.has(a.email.toLowerCase()), on: i >= from && i <= to, before: over === i, after: over === list.length && i === list.length - 1 }]}>
        <button type="button" data-chip={i} tabindex="-1" aria-haspopup="menu" title={wrong ?? (a.name ? a.email : undefined)}
          aria-label={[a.name ? `${a.name}, ${a.email}` : a.email, wrong || (keyless.has(a.email.toLowerCase()) && t('compose.noKey'))].filter(Boolean).join('. ')} onclick={(e) => { if (e.detail === 0) menu(e, i); }}>
          {#if wrong}<Icon name="warning" size={13} />{:else if keyless.has(a.email.toLowerCase())}<Icon name="unlock" size={13} />{/if}<span class="ellipsis">{a.name ?? a.email}</span>
        </button>
        <button type="button" class="x" tabindex="-1" aria-label={t('compose.removeName', { name: a.name ?? a.email })} onclick={() => { picked = { anchor: i, head: i }; remove(); }}><Icon name="close" size={13} /></button>
      </span>
    {/each}
    {#if shown.length < list.length}<button type="button" class="rest" tabindex="-1" onclick={focus}>{t('message.andMore', { count: list.length - shown.length })}</button>{/if}
    {#if place >= shown.length}{@render entryField()}{/if}
  </div>

  {#if found.length > 0 && focused}
    <ul id="{id}-list" class="scroll" role="listbox" aria-label={t('common.suggestions')}>
      {#each found as c, i (c.id)}
        <!-- The field keeps the focus and handles the keys. -->
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <li id="{id}-{i}" role="option" aria-selected={i === active} class={{ at: i === active }} onmousedown={(e) => e.preventDefault()} onpointermove={() => (active = i)} onclick={() => { take(c); input.focus(); }}>
          <Avatar name={c.name} email={c.email} size={28} />
          <span class="who"><span class="ellipsis">{c.name || c.email}</span>{#if c.name}<small class="ellipsis">{c.email}</small>{/if}</span>
        </li>
      {/each}
    </ul>
  {/if}
</div>

<style>
  .recipients { position: relative; display: flex; align-items: flex-start; gap: 8px; border-bottom: 1px solid var(--line); }
  .recipients.over { background: var(--soft); }
  label { flex: none; min-width: 28px; padding: 8px 0; color: var(--text-3); }
  .chips { flex: 1; min-width: 0; display: flex; flex-wrap: wrap; align-items: center; gap: 4px; max-height: 148px; padding: 5px 0; }
  input { flex: 1 1 auto; min-width: 60px; max-width: 100%; height: 26px; padding: 0 2px; border: 0; background: none; }
  input.inside { flex: 0 1 auto; }
  /* Until something is typed, it does not take a line of its own: nothing moves when Tab passes through.
     Behind the longest recipient there is room for the cursor. */
  input.idle { flex: 1 1 0; min-width: 0; margin-inline-start: -4px; padding: 0; }
  input.idle:focus { min-width: 8px; margin-inline-start: 0; }
  input:focus-visible { outline: none; }
  .chip { position: relative; display: inline-flex; align-items: center; min-width: 0; max-width: min(100% - 12px, 280px); height: 26px; border: 1px solid var(--line-2); border-radius: var(--r-2); background: var(--surface); touch-action: none; }
  .chip:hover { background: var(--hover); }
  .chip.on { background: var(--soft); border-color: var(--accent); color: var(--on-soft); }
  .chip.wrong { border-color: var(--danger); background: var(--danger-soft); color: var(--danger); }
  .chip.keyless:not(.wrong) { border-color: var(--warn); color: var(--warn); }
  .chip.before::before, .chip.after::after { content: ''; position: absolute; inset: -1px auto -1px -4px; width: 2px; border-radius: 1px; background: var(--accent); }
  .chip.after::after { inset: -1px -4px -1px auto; }
  .chip button { height: 100%; outline: none; }
  .chip [data-chip] { display: flex; align-items: center; gap: 5px; min-width: 0; padding-block: 0; padding-inline: 11px 2px; }
  .chip:has([data-chip]:focus-visible) { outline: 2px solid var(--accent); outline-offset: 1px; }
  .x { flex: none; display: grid; place-items: center; width: 22px; border-radius: calc(var(--r-2) - 1px); opacity: 0.7; }
  .x:hover { opacity: 1; background: var(--press); }
  .rest { height: 26px; padding: 0 10px; border-radius: var(--r-2); color: var(--accent); font-weight: 600; }
  .rest:hover { background: var(--hover); }
  .end { order: 1; flex: none; display: flex; padding: 4px 0; }
  ul { position: absolute; z-index: 5; top: calc(100% + 2px); inset-inline-start: 28px; width: min(400px, calc(100% - 28px)); max-height: 336px; margin: 0; padding: 6px; list-style: none; background: var(--raised); border: 1px solid var(--line); border-radius: var(--r-3); box-shadow: var(--shadow-2); }
  li { display: flex; align-items: center; gap: 12px; min-height: 42px; padding: 3px 10px; border-radius: var(--r-1); }
  .at { background: var(--hover); }
  .who { min-width: 0; display: grid; line-height: 1.3; }
  small { font-size: 12.5px; color: var(--text-3); }
</style>
