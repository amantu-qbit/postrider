<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  import T from '$lib/i18n/T.svelte';
  // One filter: which mail it is for, with what it would find now, and what happens to that mail.
  import Form from '$lib/components/form/Form.svelte';
  import Select from '$lib/components/form/Select.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import LabelChip from '$lib/components/LabelChip.svelte';
  import Notice from '$lib/components/Notice.svelte';
  import { rpc, RpcError, type Mailbox, type Rule, type ThreadPage } from '$lib/ipc/client';
  import { foldersOf, labelsOf } from '$lib/state/actions.svelte';
  import { app } from '$lib/state/app.svelte';
  import { categories, nameOf, pathOf } from '$lib/state/nav';
  import { dialogs } from '$lib/state/ui.svelte';
  import { discard, holdWhile } from '$lib/state/unsaved.svelte';
  import { isAddress } from '$lib/util/address';
  import { composing } from '$lib/util/events';
  import { listed, rowDate } from '$lib/util/format';
  import { build, megabytes, type Fields } from '$lib/util/query';
  import { actionsOf, addresses, deeds, filterFields, filterName, type Deeds } from '$lib/util/rule';
  import { topic } from '$lib/util/subject';
  import { untrack } from 'svelte';
  import LabelPicker from './LabelPicker.svelte';

  interface Props { rule: Rule; onsaved: (rule: Rule) => void; onclose: () => void }
  let { rule, onsaved, onclose }: Props = $props();
  const id = $props.id();
  const start = untrack(() => rule);

  let name = $state(start.name);
  let f = $state<Fields>(filterFields(start.query));
  let d = $state<Deeds>(deeds(start.actions));
  let account = $state(start.account_id);
  let stop = $state(start.stop);
  /** The query as it was typed. While it is `null`, the fields say what it is. */
  let typed = $state<string | null>(start.query && build(filterFields(start.query)) !== start.query ? start.query : null);
  let raw = $state(false);
  let tried = $state(false);
  let busy = $state(false);

  const query = $derived((typed ?? build(f)).trim());
  const result = $derived<Rule>({ ...start, name: name.trim() || filterName(query), account_id: account, query, actions: actionsOf(d), stop });
  const initial = untrack(() => JSON.stringify(result));
  const dirty = $derived(JSON.stringify(result) !== initial);
  holdWhile(() => dirty && !busy);

  // ── What it would find ──

  /** What was asked last, with what came of it. It stays in sight until the next answer, but a mistake is one only in the query it was found in. */
  let answer = $state.raw<{ to: string; found: ThreadPage | null; failure: string | null } | null>(null);
  const question = $derived(JSON.stringify([query, account]));
  const mistake = $derived(answer?.to === question ? (answer.found?.query_error ? engine(answer.found.query_error) : null) : null);
  async function look(): Promise<void> {
    const to = question;
    const answered = (found: ThreadPage | null, failure: string | null) => { if (to === question) answer = { to, found, failure }; };
    try {
      answered(await rpc('threads.list', { view: { type: 'search', query, account_id: account }, offset: 0, limit: 3, preview: true }), null);
    } catch (e) {
      answered(null, engine(RpcError.from(e).message));
    }
  }
  let again = $state(0);
  $effect(() => app.on((e) => { if (e.type === 'coverage_changed') again++; }));
  $effect(() => {
    void [again, question];
    if (!query) return;
    const timer = setTimeout(look, 300);
    return () => clearTimeout(timer);
  });

  // ── What is wrong with it ──

  const noSize = $derived(f.size.trim() !== '' && megabytes(f.size) === null);
  const gone = (id: number) => !app.mailboxById.has(id);
  const wrong = $derived({
    query: noSize ? t('filters.enterTheSizeAsANumber') : !query ? t('filters.fillInAtLeastOneOf') : mistake,
    place: typeof d.place === 'number' && gone(d.place) ? t('filters.thisFolderNoLongerExistsChoose') : null,
    labels: d.labels.some(gone) ? t('filters.removeTheLabelThatNoLonger') : null,
    deeds: result.actions.length > 0 || d.forward !== null ? null : stop ? t('filters.skippingTheFiltersBelowIsNot') : t('filters.chooseAtLeastOneThingTo'),
    forward: d.forward === null ? null : addresses(d.forward).length === 0 ? t('filters.enterAnAddress') : (addresses(d.forward).filter((a) => !isAddress(a)).map((a) => t('filters.addressIsNotAMailAddress', { address: a }))[0] ?? null),
  });

  // ── Labels and folders ──

  const scope = $derived(app.active.filter((a) => account === null || a.id === account));
  /** They belong to one account, so choosing one settles which account the filter is for. */
  function settle(box: Mailbox): void {
    if (app.multi) account = box.account_id;
  }
  function choose(next: number | null): void {
    account = next;
    if (next === null) return;
    // What the other account has under the same name is most likely meant as well.
    const same = (from: number) => {
      const old = app.mailboxById.get(from);
      return !old || old.account_id === next ? from : app.mailboxes.find((m) => m.account_id === next && m.kind === old.kind && m.name === old.name)?.id;
    };
    d.labels = [...new Set(d.labels.flatMap((l) => same(l) ?? []))];
    if (typeof d.place === 'number') d.place = same(d.place) ?? 'inbox';
  }
  type Place = Deeds['place'];
  const folders = $derived(scope.map((a) => ({
    label: scope.length > 1 ? t('filters.foldersInName', { name: a.name }) : t('filters.folders'),
    options: [...foldersOf(a.id, true).filter((m) => !m.role), ...(a.caps.multi_mailbox ? labelsOf(a.id, true) : [])].map((b): { value: Place; label: string } => ({ value: b.id, label: pathOf(b) })),
  })).filter((g) => g.options.length > 0));
  const places = $derived.by((): { value: Place; label: string }[] => {
    const standard: { value: Place; label: string }[] = [{ value: 'inbox', label: t('filters.toTheInboxAsUsual') }, { value: 'archive', label: t('filters.toTheArchiveNotToThe') }, { value: 'trash', label: t('filters.toTrash') }];
    const elsewhere = typeof d.place === 'number' && !folders.some((g) => g.options.some((o) => o.value === d.place));
    const box = app.mailboxById.get(d.place as number);
    return elsewhere ? [...standard, { value: d.place, label: box ? nameOf(box) : t('filters.aFolderThatNoLongerExists') }] : standard;
  });
  /** The button that opened the list of labels. */
  let picking = $state.raw<Element | null>(null);

  async function save(): Promise<boolean> {
    tried = true;
    // Return can be faster than the answer, and a query with a mistake in it could mean any mail.
    if (!wrong.query && answer?.to !== question) await look();
    if (Object.values(wrong).some(Boolean)) return false;
    const before = start.actions.flatMap((a) => (a.type === 'forward' ? [a.to] : []));
    const added = addresses(d.forward ?? '').filter((a) => !before.includes(a));
    if (added.length && !(await dialogs.confirm({
      title: t('filters.forwardMailToNames', { names: listed(added) }), text: t('filters.fromNowOnACopyOf'), confirm: t('filters.forwardIt'), danger: true,
    }))) return false;
    onsaved(await rpc('rules.save', $state.snapshot(result)));
    return true;
  }
  const cancel = async () => { if (!dirty || busy || (await discard())) onclose(); };

  /** The field that a mistake is in, as far as that can be told: names and addresses are never read as anything else. */
  const culprit = $derived(noSize ? 'size' : !query ? 'from' : !mistake ? null : raw && typed !== null ? 'raw' : f.words ? 'words' : f.without ? 'without' : 'raw');
  $effect(() => { if (tried && culprit === 'raw') raw = true; });
</script>

{#snippet text(key: 'from' | 'to' | 'subject' | 'words' | 'without', label: string, hint?: string)}
  {const bad = $derived(tried && culprit === key)}
  <label for="{id}-{key}">{label}</label>
  <div>
    <input id="{id}-{key}" class="field" bind:value={() => f[key], (v) => { f[key] = v; typed = null; }} autocomplete="off" spellcheck="false" aria-describedby={bad ? `${id}-wrong` : hint ? `${id}-${key}-hint` : undefined}
      aria-invalid={bad ? 'true' : undefined} {@attach (node) => { if (key === 'from') node.focus({ preventScroll: true }); }} />
    {#if hint}<small id="{id}-{key}-hint">{hint}</small>{/if}
  </div>
{/snippet}
{#snippet tick(label: string, checked: boolean, set: (on: boolean) => void)}
  <label class="tick"><input type="checkbox" {checked} onchange={(e) => set(e.currentTarget.checked)} /><span>{label}</span></label>
{/snippet}

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="editor" onkeydown={(e) => { if (e.key === 'Escape' && !e.defaultPrevented && !composing(e)) { e.preventDefault(); void cancel(); } }}>
  <h2>{start.id ? t('filters.editFilter') : t('filters.newFilter')}</h2>
  {#if start.server_note}<p class="note">{engine(start.server_note)}</p>{/if}
  <Form label={start.id ? t('filters.editFilter') : t('filters.newFilter')} confirm={start.id ? t('common.save') : t('filters.createFilter')} bind:busy onsubmit={save} ondone={onclose} oncancel={cancel}>
    <section aria-labelledby="{id}-which">
      <h3 id="{id}-which">{t('filters.whichMail')}</h3>
      <div class="grid">
        {@render text('from', t('filters.from'), t('filters.aNameAnAddressOrEverything'))}
        {@render text('to', t('filters.to'))}
        {@render text('subject', t('common.subject'))}
        {@render text('words', t('filters.hasTheWords'))}
        {@render text('without', t('filters.doesntHave'))}
        <label for="{id}-size">{t('filters.size')}</label>
        <div class="line">
          <Select label={t('filters.compareTheSize')} value={f.sizeOp} options={[{ value: 'larger', label: t('filters.largerThan') }, { value: 'smaller', label: t('filters.smallerThan') }]} onchange={(v) => { f.sizeOp = v; typed = null; }} />
          <!-- Not a field for numbers: that one hides what it does not understand, and turns at the wheel of the mouse. -->
          <input id="{id}-size" class="field size" inputmode="decimal" autocomplete="off" bind:value={() => f.size, (v) => { f.size = v; typed = null; }}
            aria-invalid={tried && culprit === 'size' ? 'true' : undefined} aria-describedby={tried && culprit === 'size' ? `${id}-wrong` : `${id}-mb`} /> <span id="{id}-mb">MB</span>
        </div>
        <span></span>
        {@render tick(t('filters.hasAnAttachment'), f.attachment, (on) => { f.attachment = on; typed = null; })}
        {#if app.multi || (account !== null && app.accounts.length > 1)}
          <label for="{id}-account">{t('filters.inTheAccount')}</label>
          <div><Select id="{id}-account" value={account ?? 0} options={[{ value: 0, label: t('common.allAccounts') }, ...app.accounts.map((a) => ({ value: a.id, label: a.name }))]} onchange={(v) => choose(v || null)} /></div>
        {/if}
      </div>
      <button type="button" class="link" aria-expanded={raw} aria-controls="{id}-query" onclick={() => (raw = !raw)}><Icon name={raw ? 'down' : 'right'} size={15} />{t('filters.showAsASearch')}</button>
      <div id="{id}-query" hidden={!raw} class="raw">
        <input class="field mono" aria-label={t('common.search')} bind:value={() => typed ?? build(f), (v) => { typed = v; f = filterFields(v); }} autocomplete="off" autocapitalize="off" spellcheck="false" aria-invalid={tried && culprit === 'raw' ? 'true' : undefined} aria-describedby={tried && culprit === 'raw' ? `${id}-wrong` : `${id}-raw`} />
        <small id="{id}-raw"><T k="filters.writtenAsInTheSearchBox">{#snippet code(text: string)}<code>{text}</code>{/snippet}</T></small>
      </div>
      <div class="found">
        {#if wrong.query}
          <p id="{id}-wrong" class={{ error: tried || mistake }} role={tried || mistake ? 'alert' : undefined}>{wrong.query}</p>
        {:else if answer?.failure}
          <p>{t('filters.whetherSomethingHereMatchesCould', { why: answer.failure })}</p>
        {:else if answer?.found && !answer.found.query_error}
          {const found = $derived(answer.found)}
          <p role="status">{found.total === 0 ? t('filters.noConversationOnThisDeviceMatches')
            : found.items.length < found.total ? t('filters.countConversationsOnThisDeviceMatch', { count: found.total })
            : t('filters.countConversationsOnThisDeviceMatch2', { count: found.total })}</p>
          {#if found.items.length}
            <ul aria-label={t('filters.examples')}>
              {#each found.items as x (x.id)}
                <li><span class="who ellipsis">{x.people.map((p) => (p.name === 'me' ? t('message.meAsSender') : p.name)).join(', ')}</span><span class="ellipsis">{topic(x.subject, x.encrypted)}</span><time class="num">{rowDate(x.date)}</time></li>
              {/each}
            </ul>
          {/if}
        {:else}
          <p>{t('filters.lookingForMailThatMatches')}</p>
        {/if}
      </div>
    </section>

    <section aria-labelledby="{id}-what">
      <h3 id="{id}-what">{t('filters.whatToDoWithIt')}</h3>
      <div class="grid">
        <label for="{id}-place">{t('filters.whereItGoes')}</label>
        <div>
          <Select id="{id}-place" value={d.place} options={places} groups={folders} onchange={(v) => { d.place = v; const box = typeof v === 'number' && app.mailboxById.get(v); if (box) settle(box); }} />
          {#if d.place === 'trash'}<small>{t('filters.itIsDeletedForGoodWhen')}</small>{/if}
          {#if tried && wrong.place}<small class="error" role="alert">{wrong.place}</small>{/if}
        </div>
        <span id="{id}-labels">{t('action.labels')}</span>
        <div class="line wrap" role="group" aria-labelledby="{id}-labels">
          {#each d.labels as l (l)}
            {const box = $derived(app.mailboxById.get(l))}
            {#if box}<LabelChip mailbox={box} onremove={() => (d.labels = d.labels.filter((x) => x !== l))} />
            {:else}<span class="gone">{t('filters.aLabelThatNoLongerExists')} <button type="button" class="link" onclick={() => (d.labels = d.labels.filter((x) => x !== l))}>{t('common.remove')}</button></span>{/if}
          {/each}
          <button type="button" class="btn small" aria-haspopup="dialog" aria-expanded={picking !== null} onclick={(e) => (picking = picking ? null : e.currentTarget)}><Icon name="plus" size={15} />{t('filters.addALabel')}</button>
          {#if tried && wrong.labels}<small class="error all" role="alert">{wrong.labels}</small>{/if}
        </div>
        <label for="{id}-tab">{t('filters.inboxTab')}</label>
        <div><Select id="{id}-tab" value={d.category} options={[{ value: '', label: t('filters.decidedAsUsual') }, ...categories.map((c) => ({ value: c.id, label: c.label }))]} onchange={(v) => (d.category = v)} /></div>
        <span></span>
        <div class="ticks">
          {@render tick(t('filters.markItAsRead2'), d.read, (on) => (d.read = on))}
          {@render tick(t('filters.starIt2'), d.star, (on) => (d.star = on))}
          {@render tick(t('filters.markItAsImportant2'), d.important, (on) => (d.important = on))}
          {@render tick(t('filters.neverTreatItAsSpam2'), d.safe, (on) => (d.safe = on))}
          {@render tick(t('filters.doNotNotifyMe'), d.quiet, (on) => (d.quiet = on))}
          {@render tick(t('filters.skipTheFiltersBelowForIt'), stop, (on) => (stop = on))}
          {@render tick(t('filters.forwardIt'), d.forward !== null, (on) => (d.forward = on ? '' : null))}
        </div>
        {#if d.forward !== null}
          <label for="{id}-forward">{t('filters.forwardTo')}</label>
          <div>
            <input id="{id}-forward" class="field" type="text" inputmode="email" bind:value={d.forward} autocomplete="off" autocapitalize="off" spellcheck="false" aria-invalid={tried && wrong.forward ? 'true' : undefined} aria-describedby="{id}-forward-note" {@attach (node) => { if (!node.value) node.focus(); }} />
            {#if tried && wrong.forward}<small id="{id}-forward-note" class="error" role="alert">{wrong.forward}</small>{:else}<small id="{id}-forward-note">{t('filters.separateSeveralAddressesWithCommas')}</small>{/if}
          </div>
          <span></span>
          <Notice icon="warning" tone="warn">{t('filters.aCopyOfEveryMessageThat')}</Notice>
        {/if}
        {#if tried && wrong.deeds}<span></span><p class="error" role="alert">{wrong.deeds}</p>{/if}
      </div>
    </section>

    <section class="grid">
      <label for="{id}-name">{t('common.name')}</label>
      <input id="{id}-name" class="field" bind:value={name} placeholder={query ? filterName(query) : t('filters.namedAfterTheMailItIs')} autocomplete="off" />
    </section>
  </Form>
</div>

{#if picking}<LabelPicker anchor={picking} accounts={scope} chosen={d.labels} onpick={(l) => { d.labels.push(l.id); settle(l); }} onclose={() => (picking = null)} />{/if}

<style>
  h2 { margin-bottom: 4px; font-size: 16px; font-weight: 650; }
  h3 { margin-bottom: 10px; font-size: 14px; font-weight: 650; }
  section { min-width: 0; padding: 14px 0 4px; }
  section + section { padding-top: 18px; border-top: 1px solid var(--line); }
  .grid { display: grid; grid-template-columns: 116px minmax(0, 1fr); align-items: baseline; gap: 9px 14px; }
  .grid > label, .grid > span, .line > span { color: var(--text-2); }
  .grid :global(.notice) { margin: 0; }
  small { display: block; margin-top: 3px; font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .line { display: flex; align-items: center; gap: 8px; }
  .wrap { flex-wrap: wrap; gap: 6px; }
  .size { width: 90px; }
  .tick { display: flex; align-items: baseline; gap: 9px; padding: 4px 0; }
  .tick input { position: relative; top: 2px; flex: none; width: 15px; height: 15px; margin: 0; accent-color: var(--fill); }
  .ticks { display: grid; grid-template-columns: repeat(auto-fill, minmax(200px, 1fr)); }
  .link { display: inline-flex; align-items: center; gap: 4px; height: 30px; padding-block: 0; padding-inline: 4px 8px; margin-inline-start: -4px; border-radius: var(--r-1); color: var(--accent); font-weight: 600; }
  .link:hover { background: var(--hover); }
  .raw { margin: 4px 0 8px; }
  .mono, code { font-family: var(--mono); font-size: 12.5px; }
  .found { margin-top: 8px; padding: 10px 12px; border-radius: var(--r-2); background: var(--sunken); color: var(--text-2); }
  ul { margin: 6px 0 0; padding: 0; list-style: none; }
  li { display: grid; grid-template-columns: minmax(0, 170px) minmax(0, 1fr) auto; gap: 12px; padding: 3px 0; }
  .who { color: var(--text); font-weight: 550; }
  time { color: var(--text-3); }
  .error { color: var(--danger); }
  .note { max-width: 75ch; color: var(--text-3); overflow-wrap: anywhere; }
  .all { flex-basis: 100%; }
  .gone { font-size: 12.5px; color: var(--danger); }
  @media (max-width: 620px) { .grid { grid-template-columns: minmax(0, 1fr); gap: 4px; } .grid > span:empty { display: none; } }
</style>
