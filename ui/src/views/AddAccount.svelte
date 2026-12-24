<script module lang="ts">
  import type { Draft } from '$lib/state/setup.svelte';

  /** Whoever leaves to look something up, in the settings or in another mail, comes back to what was typed. */
  let draft: Draft | null = null;
</script>

<script lang="ts">
  // Adding an account, from the address to the inbox. `Setup` knows which step comes next; this shows it, and
  // owns the password fields, whose content is handed over with a request and is nowhere else.
  import type { Account } from '$lib/ipc/client';
  import { app } from '$lib/state/app.svelte';
  import { INBOX, router } from '$lib/state/router.svelte';
  import { Setup } from '$lib/state/setup.svelte';
  import { attempt, floating } from '$lib/state/ui.svelte';
  import { composing } from '$lib/util/events';
  import { reveal, topmost } from '$lib/util/focus';
  import { noSecrets, type Secrets } from '$lib/util/signin';
  import { tick } from 'svelte';
  import Address from './setup/Address.svelte';
  import Bridge from './setup/Bridge.svelte';
  import Browser from './setup/Browser.svelte';
  import Certificate from './setup/Certificate.svelte';
  import Client from './setup/Client.svelte';
  import Details from './setup/Details.svelte';
  import FirstChoices from './setup/FirstChoices.svelte';
  import Hosts from './setup/Hosts.svelte';
  import Manual from './setup/Manual.svelte';
  import SignIn from './setup/SignIn.svelte';

  /** `alone`: nothing else is in the window. */
  let { alone = false }: { alone?: boolean } = $props();

  let secrets: Secrets = $state({ ...noSecrets });
  const first = !app.settings.onboarding_done;
  const setup = new Setup({ first, draft, forget: () => { Object.assign(secrets, noSecrets); }, finish });
  const step = $derived(setup.step);
  let page: HTMLElement;

  function finish(account: Account | null): void {
    // Going back from the inbox must not lead into a setup that is over.
    const show = (account_id: number | null) => router.go({ page: 'mail', view: { ...INBOX, account_id }, thread: null }, true);
    if (first) {
      attempt(app.save({ onboarding_done: true }));
      show(null);
    } else if (account) show(account.id);
    else if (history.length > 1) history.back();
    else show(null);
  }

  $effect(() => () => { draft = setup.draft; setup.dispose(); });

  /** The keyboard is in here, or nowhere because the field it was in is disabled or gone. */
  const mine = (at: EventTarget | null) => at === document.body || (at instanceof Node && page.contains(at));
  /** Where it was before that. */
  let last: HTMLElement | null = null;
  const usable = (at: HTMLElement | null) => at !== null && page.contains(at) && !at.matches(':disabled');

  /** The button to try the same again: that of the form, because the prominent one may be another way. */
  const again = () => page.querySelector<HTMLElement>('form .btn:not([type], :disabled)') ?? page.querySelector<HTMLElement>('.btn.primary:not(:disabled)');

  // Something was refused: the keyboard goes to the field it is about, or else to the button, to try again.
  // Only a question about the address leaves it where the answer is typed.
  $effect(() => {
    if (setup.refused === 0) return;
    void tick().then(() => {
      if (!mine(document.activeElement)) return;
      const wrong = page.querySelector<HTMLElement>('[aria-invalid="true"]');
      const refusal = page.querySelector<HTMLElement>('.refusal');
      if (wrong) wrong.focus();
      else if (refusal || !(document.activeElement instanceof HTMLInputElement)) (last instanceof HTMLButtonElement && usable(last) ? last : again())?.focus();
      if (wrong instanceof HTMLInputElement && wrong.type === 'password') wrong.select();
      // Enter works in every line of a long form. Without this it could look as if nothing had happened.
      if (wrong) reveal(wrong); else refusal?.scrollIntoView({ block: 'nearest' });
    });
  });
  // The waiting is over without an answer, because it was cancelled. The button for that is gone.
  $effect(() => {
    if (setup.busy) return () => void tick().then(() => { if (document.activeElement === document.body) (usable(last) ? last : again())?.focus(); });
  });

  function key(e: KeyboardEvent): void {
    if (composing(e) || !mine(e.target) || topmost() || floating.menu || floating.picker || floating.overlay) return;
    // Escape stops what is going on, or else goes one step back, and never out of a setup that has got somewhere.
    if (e.key === 'Escape') { if (setup.waiting) setup.cancel(); else if (setup.canGoBack) setup.back(); }
    // Holding Enter down must not run through the pages.
    else if (!(e.key === 'Enter' && e.repeat)) return;
    e.preventDefault();
  }
</script>

<!-- Before the shortcuts of the app, which would leave the page. -->
<svelte:window onkeydowncapture={key} />

<div class={['page scroll', { alone }]} bind:this={page} onfocusin={(e) => (last = e.target as HTMLElement)}>
  <div class={['column', { wide: step.name === 'manual' }]}>
    {#if step.name === 'address' || step.name === 'looking' || step.name === 'lost'}<Address {setup} />
    {:else if step.name === 'signin'}{#key setup.candidate}<SignIn {setup} bind:secrets />{/key}
    {:else if step.name === 'manual'}<Manual {setup} bind:secrets />
    {:else if step.name === 'bridge'}<Bridge {setup} bind:secrets />
    {:else if step.name === 'client'}<Client {setup} {secrets} provider={step.provider} />
    {:else if step.name === 'browser'}<Browser {setup} />
    {:else if step.name === 'hosts'}<Hosts {setup} hosts={step.hosts} onconfirm={() => setup.confirmHosts(secrets)} />
    {:else if step.name === 'certificate'}{#key step.certificate}<Certificate {setup} certificate={step.certificate} known={step.known} ontrust={() => setup.trust(secrets)} />{/key}
    {:else if step.name === 'details'}<Details {setup} account={step.account} />
    {:else}<FirstChoices {setup} />{/if}
    {#if __DEMO__}<p class="demo">This is a demonstration. Nothing you type leaves this page, but please enter nothing real.</p>{/if}
  </div>
</div>

<style>
  .page { height: 100%; padding: clamp(20px, 7vh, 72px) 24px 48px; scrollbar-gutter: stable both-edges; }
  .column { width: min(440px, 100%); margin: 0 auto; }
  .wide { width: min(560px, 100%); }
  .page :global(.field:disabled) { opacity: 0.6; }
  .demo { margin: 28px 0 0; color: var(--text-3); font-size: 13px; }
  /* Room for the label above, and for the message and the usual reasons below. */
  .page :global([aria-invalid='true']) { scroll-margin-block: 56px 200px; }
  .alone .column { padding: 28px 32px 32px; box-sizing: content-box; max-width: calc(100% - 64px); border-radius: var(--r-3); background: var(--surface); box-shadow: var(--shadow-1); }
</style>
