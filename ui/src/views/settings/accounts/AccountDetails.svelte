<script lang="ts">
  import { engine } from '$lib/i18n/engine';
  import { t } from '$lib/i18n/i18n.svelte';
  // Everything that can be changed about one account.
  import Colors from '$lib/components/form/Colors.svelte';
  import LoadError from '$lib/components/form/LoadError.svelte';
  import Setting from '$lib/components/form/Setting.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/IconButton.svelte';
  import { rpc, type Account, type CertificateProblem, type Identity } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { loaded } from '$lib/state/loaded.svelte';
  import { attempt, dialogs, toasts, type Question } from '$lib/state/ui.svelte';
  import { offerUndo } from '$lib/state/undo';
  import { once } from '$lib/util/events';
  import { sentences } from '$lib/util/format';
  import { fingerprintLines, issuerOf, reasonOf } from '$lib/util/certificate';
  import { protocolNames } from '$lib/util/servers';
  import { onDestroy, onMount } from 'svelte';
  import ExportMail from '../ExportMail.svelte';
  import ImportMail from '../ImportMail.svelte';
  import { change } from './change';
  import type { Fix } from './status';
  import { serverInWords, signInWords } from './servers';
  import { datesOf, whenActive } from './vacation';

  let { account, onfix }: { account: Account; onfix: (fix: Fix) => void } = $props();
  const c = $derived(account.config);
  const id = $derived(account.id);

  // ── Name ──

  // In two steps: the engine often sends the same account again, and that must not replace what is being typed.
  const savedName = $derived(account.name);
  let name = $derived(savedName);
  function rename(): void {
    const next = name.trim();
    // It is needed wherever accounts are told apart, and the address is one that always fits.
    name = next || account.email;
    if (name !== account.name) change(account, 'name', name);
  }
  // Not every browser reports a change of a field that goes away while someone types in it.
  onDestroy(() => { if (app.accountById.has(id)) rename(); });

  // ── Servers ──

  const servers = $derived.by((): [string, string][] => {
    const { incoming, outgoing, sieve } = c;
    const users = new Set([incoming, outgoing].flatMap((s) => ('server' in s ? [s.server.username] : 'username' in s ? [s.username] : [])).concat(sieve?.username ?? []));
    return [
      [t('accounts.incomingMail'), `${protocolNames[incoming.protocol]}${'server' in incoming ? ` · ${serverInWords(incoming.server)}` : incoming.protocol === 'graph' ? '' : ` · ${incoming.protocol === 'jmap' ? incoming.session_url : incoming.url}`}`],
      ...(incoming.protocol === 'pop3' ? [[t('accounts.keptOnTheServer'), incoming.keep_days === null ? t('accounts.untilYouDeleteThemHere') : incoming.keep_days === 0 ? t('accounts.notAtAllThisComputerHas') : t('accounts.forCountDays', { count: incoming.keep_days })] as [string, string]] : []),
      [t('accounts.outgoingMail'), outgoing.protocol === 'smtp' ? `SMTP · ${serverInWords(outgoing.server)}` : t('accounts.throughTheSameServer')],
      [t('accounts.filters'), sieve ? t('accounts.alsoOnTheServerWithManagesieve', { serverInWords: serverInWords(sieve) }) : t('accounts.onThisComputerOnly')],
      ...(users.size ? [[t('common.userName'), [...users].join(', ')] as [string, string]] : []),
      [t('accounts.signingIn'), signInWords(c.sign_in)],
    ];
  });

  async function distrust(x: CertificateProblem): Promise<void> {
    // Not with Undo: it can be accepted again only once the server has shown it again.
    const yes = await dialogs.confirm({ title: t('accounts.stopTrustingHost', { host: x.host }), text: t('accounts.postriderDoesNotConnectToIt'), confirm: t('accounts.stopTrustingIt'), danger: true });
    if (yes) attempt(rpc('accounts.trust_certificate', { host: x.host, port: x.port, sha256: x.sha256, trusted: false }));
  }

  // ── Addresses ──

  let editing = $state.raw<{ identity: Identity | null } | null>(null);
  /** It comes back under its old number, because drafts know it by that. */
  const removeIdentity = (i: Identity) => attempt(offerUndo(rpc('identities.delete', { identity_id: i.id }), t('accounts.emailRemoved', { email: i.email }), () => rpc('identities.save', i), t('accounts.emailIsBack', { email: i.email })));

  // ── Automatic reply ──

  const canAnswer = $derived(account.caps.vacation);
  const vacation = loaded(async () => (canAnswer && account.enabled ? rpc('accounts.vacation', { account_id: id }) : null));
  let away = $state(false);

  // ── Leaving ──

  // How much exists only here changes with every message that arrives, and nobody says so.
  onMount(() => void app.reload().catch(() => {}));
  let asked = false;
  let removing = $state(false);
  async function remove(): Promise<void> {
    if (asked) return;
    asked = true;
    try {
      await app.reload();
      const a = app.accountById.get(id);
      if (!a || !(await dialogs.confirm(farewell(a)))) return;
      removing = true;
      await rpc('accounts.remove', { account_id: id });
      toasts.show(t('accounts.nameRemoved', { name: a.name }));
    } catch (e) {
      toasts.error(e);
    } finally {
      asked = removing = false;
    }
  }
  function farewell({ name, email, only_here, caps }: Account): Question {
    const unsent = app.outbox.filter((o) => o.account_id === id && o.state !== 'sent').length;
    const count = only_here;
    const lost = count === 0 ? null
      : unsent === 0 ? t('accounts.countMessagesExistOnlyOnThis', { count })
      : unsent === count ? t('accounts.countMessagesExistOnlyOnThis2', { count })
      : t('accounts.countMessagesExistOnlyOnThis3', { count, unsent });
    const all = {
      oauth: t('accounts.everythingPostriderHasStoredForEmail', { email }),
      password: t('accounts.everythingPostriderHasStoredForEmail2', { email }),
      app_password: t('accounts.everythingPostriderHasStoredForEmail3', { email }),
      api_token: t('accounts.everythingPostriderHasStoredForEmail4', { email }),
    }[c.sign_in.type];
    return {
      title: t('accounts.removeName', { name }), danger: true, confirm: only_here === 0 ? t('accounts.removeAccount') : t('accounts.removeAndLoseCountMessages', { count }),
      text: sentences(lost, all, caps.drop_box ? t('accounts.mailThatIsStillOnThe') : t('accounts.nothingChangesOnTheServerYour')),
    };
  }
</script>

<div class="details">
  <section>
    <Setting label={t('common.name')} hint={t('accounts.onlyYouSeeIt')}>
      {#snippet children(field)}<input id={field} class="field name" bind:value={name} autocomplete="off" spellcheck="false" maxlength="60" onchange={rename} />{/snippet}
    </Setting>
    <Setting group label={t('accounts.colour')} hint={t('accounts.marksItsMailInMixedLists')}>
      {#snippet children(field)}<Colors labelledby={field} value={account.color} onchange={(color) => change(account, 'color', color)} />{/snippet}
    </Setting>
  </section>

  <section aria-labelledby="servers-{id}">
    <header><h3 id="servers-{id}">{t('accounts.servers')}</h3>
      <span class="buttons">
        {#if c.sign_in.type === 'oauth'}<button type="button" class="btn small" onclick={() => onfix('browser')}>{t('accounts.signInAgain')}</button>{:else}<button type="button" class="btn small" onclick={() => onfix('password')}>{{ password: t('accounts.changePassword'), app_password: t('accounts.changeAppPassword'), api_token: t('accounts.changeApiToken') }[c.sign_in.type]}</button>{/if}
        <button type="button" class="btn small" onclick={() => onfix('servers')}>{t('accounts.editServers')}</button>
      </span>
    </header>
    <dl class="selectable">{#each servers as [what, value] (what)}<dt>{what}</dt><dd>{value}</dd>{/each}</dl>
    {#if account.certificate_exceptions.length}
      <h4>{t('accounts.certificatesYouAccepted')}</h4>
      <ul>
        {#each account.certificate_exceptions as x (`${x.host}:${x.port}/${x.sha256}`)}
          <li>
            <Icon name="shieldoff" size={18} />
            <span class="main selectable"><b>{t('accounts.hostPortPort', { host: x.host, port: String(x.port) })}</b><small>{t('accounts.whyIssuedByName', { why: reasonOf(x), name: issuerOf(x) })}</small><small class="mono" title="SHA-256">{#each fingerprintLines(x.sha256) as line, i (i)}<span>{line}</span>{/each}</small></span>
            <button type="button" class="btn small" onclick={() => distrust(x)}>{t('accounts.stopTrustingIt')}</button>
          </li>
        {/each}
      </ul>
    {/if}
  </section>

  <section aria-labelledby="from-{id}">
    <header><h3 id="from-{id}">{t('accounts.addressesToSendFrom')}</h3><span class="buttons"><button type="button" class="btn small" onclick={() => (editing = { identity: null })}>{t('accounts.addAddress')}</button></span></header>
    <ul>
      {#each account.identities as i (i.id)}
        {const only = $derived(account.identities.length === 1)}
        <li>
          <span class="main selectable"><b>{i.name || i.email}</b>{#if i.name}<small>{i.email}</small>{/if}
            <small class="tags">
              {#if i.is_default && !only}<span>{t('accounts.default')}</span>{/if}
              {#if i.signature_html}<span>{t('accounts.signature')}</span>{/if}
              {#if i.reply_to}<span>{t('accounts.repliesGoToReplyTo', { reply_to: i.reply_to })}</span>{/if}
              {#if i.sign_by_default}<span>{t('accounts.signsMail')}</span>{/if}
              {#if i.encrypt_when_possible}<span>{t('accounts.encryptsWhenPossible')}</span>{/if}
            </small>
          </span>
          <IconButton small icon="compose" label={t('accounts.editEmail', { email: i.email })} onclick={() => (editing = { identity: i })} />
          {#if !only}<IconButton small icon="trash" label={t('accounts.removeEmail', { email: i.email })} onclick={once(() => removeIdentity(i))} />{/if}
        </li>
      {/each}
    </ul>
  </section>

  <section aria-labelledby="away-{id}">
    <header><h3 id="away-{id}">{t('accounts.automaticReply')}</h3>
      {#if canAnswer && vacation.value}<span class="buttons"><button type="button" class="btn small" onclick={() => (away = true)}>{vacation.value.enabled ? t('common.edit') : t('accounts.setUp')}</button></span>{/if}
    </header>
    {#if !canAnswer}
      {const lacks = $derived((c.incoming.protocol === 'imap' || c.incoming.protocol === 'pop3') && !c.sieve)}
      <p>{lacks ? t('accounts.notAvailableTheServerHasTo', { protocol: protocolNames[c.incoming.protocol] }) : t('accounts.notAvailableThisServerCannotReply')}
        {#if lacks}<button type="button" class="inline-link" onclick={() => onfix('servers')}>{t('accounts.setUpManagesieve')}</button>{/if}
      </p>
    {:else if !account.enabled}
      <p>{t('accounts.itIsOnTheServerSwitch')}</p>
    {:else}
      <LoadError what={t('accounts.theAutomaticReply')} of={vacation} />
      {#if vacation.value}<p>{whenActive(vacation.value.enabled, datesOf(vacation.value))}</p>{:else if !vacation.error}<p>{t('accounts.askingTheServer')}</p>{/if}
    {/if}
  </section>

  <section>
    {#if account.enabled}<ImportMail {account} />{/if}
    <ExportMail {account} />
    <Setting group label={t('accounts.removeThisAccount')} hint={account.only_here === 0 ? t('accounts.fromThisComputerOnlyNothingChanges') : t('accounts.countMessagesExistOnlyHereAnd', { count: account.only_here })}>
      {#snippet children(field)}<button type="button" class="btn danger" aria-describedby={field} aria-busy={removing} onclick={remove}>{removing ? t('accounts.removing') : t('accounts.remove')}</button>{/snippet}
    </Setting>
  </section>
</div>

{#if editing}
  {#await import('./IdentityForm.svelte') then { default: IdentityForm }}<IdentityForm {account} identity={editing.identity} onclose={() => (editing = null)} />{/await}
{/if}
{#if away && vacation.value}
  {#await import('./VacationForm.svelte') then { default: VacationForm }}<VacationForm {account} vacation={vacation.value!} onsaved={(v) => (vacation.value = v)} onclose={() => (away = false)} />{/await}
{/if}

<style>
  .details { padding-bottom: 6px; }
  section { padding: 6px 0; border-top: 1px solid var(--line); }
  section > :global(.setting + .setting) { border-top: 1px solid var(--line); }
  header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 4px 12px; min-height: 42px; }
  h3 { font-weight: 650; }
  h4 { margin: 12px 0 2px; font-weight: 550; }
  .buttons { display: flex; flex-wrap: wrap; gap: 8px; }
  .name { width: 250px; }
  p { max-width: 62ch; padding-bottom: 10px; color: var(--text-2); }
  dl { display: grid; grid-template-columns: 132px minmax(0, 1fr); gap: 5px 16px; margin: 0; padding-bottom: 10px; }
  dt { color: var(--text-3); }
  dd { margin: 0; overflow-wrap: anywhere; }
  ul { margin: 0; padding: 0 0 4px; list-style: none; }
  li { display: flex; align-items: center; gap: 4px 10px; min-height: 46px; padding: 6px 0; }
  li + li { border-top: 1px solid var(--line); }
  li > :global(svg) { color: var(--warn); }
  .main { flex: 1; min-width: 0; display: grid; overflow-wrap: anywhere; }
  b { font-weight: 550; }
  small { font-size: 12.5px; line-height: 1.45; color: var(--text-3); }
  .mono { font-family: var(--mono); font-size: 11.5px; }
  .mono span { display: block; }
  .tags { display: flex; flex-wrap: wrap; gap: 4px 6px; }
  .tags:not(:has(span)) { display: none; }
  .tags span { margin-top: 3px; padding: 1px 8px; border-radius: var(--r-1); background: var(--sunken); color: var(--text-2); }
</style>
