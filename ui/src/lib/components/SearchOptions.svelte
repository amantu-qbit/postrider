<script lang="ts">
  import { t } from '$lib/i18n/i18n.svelte';
  import { searchBoxes, searchPlaces } from '$lib/state/nav';
  import { build, parse, type Fields } from '$lib/util/query';
  import { anyTime, describeWhen, same, spans } from '$lib/util/when';
  import { untrack } from 'svelte';

  interface Props { query: string; onsearch: (query: string) => void; onfilter: (query: string) => void }
  let { query, onsearch, onfilter }: Props = $props();

  let f = $state<Fields>(untrack(() => parse(query)));
  const result = $derived(build(f));
  const labels = searchBoxes();
  /** Typed into the search field, and not one of those above. */
  const other = $derived(f.where && ![...searchPlaces, ...labels].some((p) => p.value === f.where) ? f.where : null);

  /** Two days instead of one of the usual spans. */
  let between = $state(untrack(() => !!(f.after || f.before)));
  const listed = $derived(spans.some((s) => same(s.when, f)));
  const wrong = $derived(f.after !== '' && f.before !== '' && f.after > f.before);
  function choose(label: string): void {
    between = label === 'between';
    Object.assign(f, spans.find((s) => s.label === label)?.when ?? anyTime);
  }
</script>

<form onsubmit={(e) => { e.preventDefault(); onsearch(result); }}>
  <label for="so-from">{t('search.from')}</label><input id="so-from" class="field" bind:value={f.from} data-autofocus autocomplete="off" />
  <label for="so-to">{t('search.to')}</label><input id="so-to" class="field" bind:value={f.to} autocomplete="off" />
  <label for="so-subject">{t('common.subject')}</label><input id="so-subject" class="field" bind:value={f.subject} autocomplete="off" />
  <label for="so-words">{t('search.hasTheWords')}</label><input id="so-words" class="field" bind:value={f.words} autocomplete="off" />
  <label for="so-without">{t('search.without')}</label><input id="so-without" class="field" bind:value={f.without} autocomplete="off" />
  <label for="so-size">{t('search.size')}</label>
  <div class="pair">
    <select class="field" bind:value={f.sizeOp} aria-label={t('search.compareSize')}><option value="larger">{t('search.largerThan')}</option><option value="smaller">{t('search.smallerThan')}</option></select>
    <input id="so-size" class="field" type="number" min="0" step="any" bind:value={() => f.size, (v) => (f.size = v === null || v === undefined ? '' : String(v))} /><span>MB</span>
  </div>
  <label for="so-within">{t('search.date')}</label>
  <div class="pair">
    <select id="so-within" class="field when" value={between ? 'between' : describeWhen(f)} onchange={(e) => choose(e.currentTarget.value)}>
      {#each spans as s (s.label)}<option value={s.label}>{s.label}</option>{/each}
      <option value="between">{t('search.betweenTwoDays')}</option>
      {#if !listed && !between}<option value={describeWhen(f)}>{describeWhen(f)}</option>{/if}
    </select>
    {#if between}<span class="days"><input class="field" type="date" aria-label={t('search.firstDay')} bind:value={f.after} /> – <input class="field" type="date" aria-label={t('search.lastDay')} aria-invalid={wrong} bind:value={f.before} /></span>{/if}
  </div>
  <label for="so-where">{t('search.searchIn')}</label>
  <select id="so-where" class="field" bind:value={f.where}>
    {#each searchPlaces as { value, label } (value)}<option {value}>{label}</option>{/each}
    {#if labels.length}<optgroup label={t('search.labelsAndFolders')}>{#each labels as { value, label } (value)}<option {value}>{label}</option>{/each}</optgroup>{/if}
    {#if other}<option value={other}>{other.replaceAll('"', '')}</option>{/if}
  </select>
  <span></span>
  <div class="checks">
    <label><input type="checkbox" bind:checked={f.attachment} /> {t('search.hasAttachment')}</label>
    <label><input type="checkbox" bind:checked={f.unread} /> {t('search.unread')}</label>
    <label><input type="checkbox" bind:checked={f.starred} /> {t('mailbox.starred')}</label>
  </div>
  <div class="buttons">
    <button type="button" class="btn quiet" disabled={!result || wrong} onclick={() => onfilter(result)}>{t('search.createFilter')}</button>
    <button type="submit" class="btn primary" disabled={!result || wrong}>{t('common.search')}</button>
  </div>
</form>

<style>
  form { display: grid; grid-template-columns: fit-content(110px) minmax(0, 1fr); align-items: center; gap: 8px 12px; padding: 14px 16px 12px; }
  form > label { color: var(--text-2); }
  .pair { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
  .pair select { width: 150px; }
  .pair input[type='number'] { width: 90px; }
  .pair .when { width: 190px; }
  .days { display: flex; align-items: center; gap: 6px; color: var(--text-3); }
  .days input { width: 142px; }
  .checks { display: flex; flex-wrap: wrap; gap: 6px 18px; padding: 4px 0; }
  .checks label { display: flex; align-items: center; gap: 7px; }
  .buttons { grid-column: 1 / 3; display: flex; justify-content: flex-end; gap: 8px; margin-top: 4px; }
  input[type='checkbox'] { width: 15px; height: 15px; margin: 0; accent-color: var(--accent); }
</style>
