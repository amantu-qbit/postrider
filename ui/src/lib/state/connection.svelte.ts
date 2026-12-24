// Changing how an account connects: its servers, its password, or a new permission from the browser. The
// engine tries it before it saves anything, and what the servers answer decides what is shown next.
//
//   form ─┬─ (client) ── browser ─┬─ (certificate) ── saved
//   ask ──┘                       └─ back to where it began, with the reason
//
// It is the counterpart of `Setup`, for an account that exists: passwords only pass through, as arguments,
// and `#run` tells whether an answer still belongs to what is on the screen.
import { t } from '$lib/i18n/i18n.svelte';
import { RpcError, type Account, type AccountConfig, type CertificateProblem, type OAuthClient, type OAuthProvider, type ServerPart, type SignIn } from '$lib/ipc/client';
import { blank, check, fromConfig, needed, settle, toConfig, type Errors, type Servers } from '$lib/util/servers';
import { cleanSecret, cleanSending, explain, explainOAuth, fieldFor, noSecrets, secretMissing, sentence, wantsClient, type Problem, type Secrets } from '$lib/util/signin';
import { app } from './app.svelte';
import { BrowserSignIn, engine, type Engine } from './oauth.svelte';
import { toasts } from './ui.svelte';

/** What is changed. With `servers` and `password` it begins with a form, with `browser` in the browser. */
export type Mode = 'servers' | 'password' | 'browser';
export type Stage =
  | { name: 'form' }
  /** The provider wants a registration that this build does not have. */
  | { name: 'client'; provider: OAuthProvider }
  /** Before the browser opens: where it goes, and why that is necessary. */
  | { name: 'ask'; provider: OAuthProvider; why: string | null }
  | { name: 'browser'; provider: OAuthProvider }
  /** `known`: the same certificate, accepted before for another port or another server. */
  | { name: 'certificate'; certificate: CertificateProblem; known: CertificateProblem | null };

export interface Backend extends Engine {
  /** The server of an account that has just refused to let us in. */
  refused(account_id: number): ServerPart | undefined;
  /** It ended after the window was closed, or after it was called off. */
  late(account: Account, error: RpcError | null): void;
}
const real: Backend = {
  ...engine,
  refused: (id) => app.sync.get(id)?.error?.server,
  late: (account, error) => {
    if (error) toasts.error(new RpcError({ ...error, message: t('connection.theConnectionOfNameWasNot', { name: account.name, why: sentence(error.message) }) }));
    else toasts.show(t('connection.theConnectionOfNameWasChanged', { name: account.name }));
  },
};
const oauthOf = (s: SignIn): OAuthProvider | null => (s.type === 'oauth' ? s.provider : null);

export class Connection {
  stage = $state.raw<Stage>({ name: 'form' });
  /** The form for the servers. */
  servers = $state.raw<Servers>(blank());
  problem = $state.raw<Problem | null>(null);
  /** Goes up whenever something was refused: the focus has to go there, even if it is the same thing again. */
  refused = $state(0);
  busy = $state(false);
  /** Sending has a password of its own, or will have one. */
  separate = $state(false);
  readonly browser: BrowserSignIn;
  /** As it was when the window was opened. */
  readonly account: Account;
  readonly mode: Mode;
  /** The page says that it is the server for sending that wants another password. */
  readonly aboutSending: boolean;

  /** Once the form was sent, what is missing may be pointed out. */
  #tried = $state(false);
  /** `false` once the user has gone on without them. */
  #filters = $state(true);
  /** The stored password was refused, so it has to be entered although it was not asked for. */
  #refusedMain = $state(false);

  readonly config: AccountConfig = $derived.by(() => {
    if (this.mode === 'servers') return toConfig(this.servers);
    return this.#filters ? this.account.config : { ...this.account.config, sieve: null };
  });
  readonly signIn: SignIn = $derived(this.config.sign_in);
  readonly changed = $derived.by(() => JSON.stringify(this.config) !== this.#before);
  /** By field, for `ServerForm`. No encryption is pointed out at once, everything else after the first try. */
  readonly errors: Errors = $derived.by(() => {
    if (this.mode !== 'servers') return {};
    const all = check(this.servers);
    const shown: Errors = this.#tried ? { ...all } : {};
    for (const f of ['incoming.tls', 'outgoing.tls', 'filters.tls'] as const) if (all[f]) shown[f] = all[f];
    const { at, text } = this.problem ?? { at: null, text: '' };
    if (at && at !== 'password' && at !== 'smtp_password') shown[at] = text;
    return shown;
  });
  /** Sending wants a password, and it can be another one than for receiving. */
  readonly sends = $derived.by(() => {
    const { outgoing, sign_in } = this.config;
    return sign_in.type !== 'oauth' && outgoing.protocol === 'smtp' && outgoing.server.username !== '';
  });
  // What is asked for does not depend on what is being typed. A field must not go away because of another one.
  readonly #needs = $derived.by(() => this.#needed(false));
  /** The password, or with OAuth a new permission. */
  readonly asks: 'needed' | 'offered' | null = $derived.by(() => (this.#needs.main || this.#refusedMain ? 'needed' : this.mode === 'password' ? 'offered' : null));
  /** The password of its own that sending has cannot be kept. */
  readonly needsSending = $derived(this.#needs.sending);

  #b: Backend;
  #done: (changed: boolean) => void;
  #before = '';
  /** Certificates the user has accepted in this window, by fingerprint. */
  #accepted = new Map<string, CertificateProblem>();
  #run = 0;
  /** The attempt that the user has called off. */
  #calledOff = 0;
  #gone = false;

  /** `done` closes the window: the account was changed, or there was nothing to change. */
  constructor(account: Account, mode: Mode, done: (changed: boolean) => void, backend: Backend = real) {
    this.account = account;
    this.mode = mode;
    this.#done = done;
    this.#b = backend;
    this.browser = new BrowserSignIn(backend);
    this.servers = fromConfig(account.config, account.email);
    this.aboutSending = mode === 'password' && backend.refused(account.id) === 'outgoing';
    this.separate = account.own_smtp_password || this.aboutSending;
    this.#before = JSON.stringify(this.config);
    const provider = oauthOf(account.config.sign_in);
    if (mode !== 'browser' || !provider) return;
    // A service that somebody entered is named before the browser goes there. Everybody knows the others.
    if (provider.type === 'custom') this.stage = { name: 'ask', provider, why: null };
    else void this.openBrowser();
  }

  edit(servers: Servers): void {
    this.servers = servers;
    // What a server said is about what was sent to it.
    const at = this.problem?.at;
    if (at !== 'password' && at !== 'smtp_password') this.problem = null;
  }
  /** Sending gets a password of its own, or uses the same one as receiving from now on. */
  setSeparate(on: boolean): void {
    this.separate = on;
    if (this.problem?.at === 'smtp_password') this.problem = null;
  }

  // ── Trying and saving ──

  async submit(secrets: Secrets): Promise<void> {
    if (this.busy) return;
    this.problem = null;
    this.#tried = true;
    if (this.mode === 'servers') {
      this.servers = settle(this.servers);
      if (Object.keys(check(this.servers)).length > 0) return void this.refused++;
    }
    const { sign_in } = this.config;
    if (sign_in.type === 'oauth') {
      if (this.#needs.main) return this.openBrowser();
      return this.changed ? this.#update(noSecrets, null) : this.#done(false);
    }
    const main = secrets[fieldFor(sign_in)];
    const sending = this.separate && this.sends ? secrets.sending : '';
    const need = this.#needed(sending !== '');
    const nothing = !main && !sending && !(this.account.own_smtp_password && !this.separate);
    if (nothing && !need.main && !need.sending && this.mode === 'servers' && !this.#refusedMain) return this.changed ? this.#update(secrets, null) : this.#done(false);
    if (need.sending && !sending) return this.#refuse(plain(t('connection.enterThePasswordForSending'), 'smtp_password'));
    // Whoever changes the one for sending alone does not have to know the other.
    if (!main && (need.main || nothing)) {
      return this.#refuse(this.separate && !need.main && this.aboutSending ? plain(t('connection.enterThePasswordForSending'), 'smtp_password') : plain(secretMissing(sign_in), 'password'));
    }
    await this.#update(secrets, null);
  }

  /** Accept the certificate that is shown, for this server and from now on, and go on with it. */
  async trust(secrets: Secrets): Promise<void> {
    if (this.busy || this.stage.name !== 'certificate' || !this.stage.certificate.can_trust) return;
    const { certificate } = this.stage;
    const exception = { host: certificate.host, port: certificate.port, sha256: certificate.sha256 };
    const run = this.#wait();
    try {
      await this.#b.call('accounts.trust_certificate', { ...exception, trusted: true });
    } catch (e) {
      if (run === this.#run) this.#refuse(plain(RpcError.from(e).message));
      return;
    }
    // Whoever has gone back does not want it any more.
    if (run !== this.#run) return void this.#b.call('accounts.trust_certificate', { ...exception, trusted: false }).catch(() => {});
    this.#accepted.set(certificate.sha256, certificate);
    const flow = this.browser.take(this.account.email, this.config);
    await this.#update(secrets, flow, flow !== null);
  }

  /** Go on without filters on the server, if that is the one that refuses. */
  async withoutFilters(secrets: Secrets): Promise<void> {
    this.#filters = false;
    this.servers = { ...this.servers, filters: false };
    await this.submit(secrets);
  }

  // ── In the browser ──

  /** Asks for a new permission, and uses it. */
  async openBrowser(): Promise<void> {
    const { config, account: { email } } = this;
    const provider = oauthOf(config.sign_in);
    if (this.busy || !provider) return;
    const kept = this.browser.take(email, config);
    if (kept) return this.#update(noSecrets, kept, true);
    this.browser.giveBack();
    const run = ++this.#run;
    this.problem = null;
    this.stage = { name: 'browser', provider };
    try {
      const stranger = await this.browser.isStranger(provider);
      if (run !== this.#run) return;
      if (stranger) return void (this.stage = { name: 'client', provider });
      const flow = await this.browser.start(email, config);
      if (run === this.#run) await this.#update(noSecrets, flow);
    } catch (e) {
      if (run !== this.#run) return;
      const error = RpcError.from(e);
      const { opened } = this.browser;
      // Whether a service that somebody entered wants a registration, only the attempt can tell.
      if (!opened && !this.browser.client(provider) && wantsClient(error)) return void (this.stage = { name: 'client', provider });
      this.#home();
      this.#refuse(explainOAuth(error, provider, opened));
    }
  }
  /** Look at the client id again, in case the provider objects to it. */
  editClient(provider: OAuthProvider): void {
    this.#callOff();
    this.problem = null;
    this.stage = { name: 'client', provider };
  }
  async saveClient(client: OAuthClient): Promise<void> {
    if (this.busy) return;
    const run = this.#wait();
    try {
      await this.browser.saveClient(client);
    } catch (e) {
      if (run === this.#run) this.#refuse(plain(RpcError.from(e).message));
      return;
    }
    if (run !== this.#run) return;
    this.busy = false;
    await this.openBrowser();
  }

  // ── Moving about ──

  /** Stops whatever goes on, and goes back to the form. `false` if there is none, or if it is there already. */
  back(): boolean {
    const leaves = this.mode === 'browser' || (this.stage.name === 'form' && !this.busy);
    this.#callOff();
    if (leaves) return false;
    this.problem = null;
    this.stage = { name: 'form' };
    return true;
  }

  /** The window is gone. What the engine has begun goes on, and there will be word of it. */
  dispose(): void {
    this.#gone = true;
    this.#stop();
    this.browser.giveBack();
  }

  /** Where it began. */
  #home(): void {
    const provider = oauthOf(this.signIn);
    this.stage = this.mode === 'browser' && provider ? { name: 'ask', provider, why: null } : { name: 'form' };
  }

  // ── The engine ──

  /** Sending goes on with the password of its own that it has. There is no field for it where the browser signs in. */
  get #keepsOwn(): boolean {
    const { own_smtp_password, config } = this.account;
    return own_smtp_password && (this.signIn.type === 'oauth' ? config.sign_in.type === 'oauth' : this.separate);
  }
  /** `typed`: a new one for sending. */
  #needed(typed: boolean): { main: boolean; sending: boolean } {
    return needed(this.account, this.config, typed ? 'new' : this.#keepsOwn ? 'kept' : 'none');
  }

  /** `kept`: the permission is from an earlier attempt. */
  async #update(secrets: Secrets, flow: string | null, kept = false): Promise<void> {
    const { account, config } = this;
    const { sign_in } = config;
    const run = this.#wait();
    const main = sign_in.type === 'oauth' ? '' : cleanSecret(sign_in, secrets[fieldFor(sign_in)]);
    const sending = this.separate && this.sends ? cleanSending(sign_in, secrets.sending) : '';
    const same = account.own_smtp_password && !this.#keepsOwn;
    try {
      await this.#b.call('accounts.update', {
        account_id: account.id, name: null, color: null, enabled: null, position: null, config: this.changed ? config : null,
        password: main || null, smtp_password: sending ? { type: 'own', password: sending } : same ? { type: 'same_as_incoming' } : null, oauth_flow: flow,
      });
    } catch (e) {
      const error = RpcError.from(e);
      const current = run === this.#run;
      if (flow !== null && current) this.browser.failed(flow, account.email, config, error);
      else if (flow !== null) this.browser.giveBack(flow);
      if (current) {
        this.busy = false;
        // One that was kept may be too old by now. Then the browser is asked again, as if there had been none.
        if (kept && (error.kind === 'not_found' || error.kind === 'state_expired')) return this.openBrowser();
        this.#failed(error, sending !== '', flow !== null);
      } else if (this.#gone && run !== this.#calledOff) this.#b.late(account, error);
      return;
    }
    this.browser.giveBack();
    // It was too late to call it off, and something else is going on by now, or the window is gone.
    if (run !== this.#run && (this.#gone || this.busy)) return this.#b.late(account, null);
    this.#stop();
    this.#done(true);
  }

  #failed(error: RpcError, separate: boolean, signedIn: boolean): void {
    const { config } = this;
    const provider = oauthOf(config.sign_in);
    if (error.kind === 'certificate' && error.certificate) {
      const { sha256 } = error.certificate;
      this.stage = { name: 'certificate', certificate: error.certificate, known: this.#accepted.get(sha256) ?? this.account.certificate_exceptions.find((c) => c.sha256 === sha256) ?? null };
      return;
    }
    // The permission there was is not good for these servers. That is no reason for an alarm, but for a new one.
    if (provider && !signedIn && error.kind === 'auth') return void (this.stage = { name: 'ask', provider, why: sentence(error.message) });
    this.#home();
    const problem = explain(error, config, separate);
    if (problem.at === 'smtp_password') this.separate = true;
    if (problem.at === 'password') this.#refusedMain = true;
    // Its field may not be here: the servers can only be changed in their own form.
    this.#refuse(this.mode === 'servers' || problem.at === 'password' || problem.at === 'smtp_password' ? problem : { ...problem, at: null });
  }

  /** The beginning of a wait. Returns what `#run` has to be when it is over for the answer to matter. */
  #wait(): number {
    this.busy = true;
    this.problem = null;
    return ++this.#run;
  }
  #stop(): void {
    this.#run++;
    this.busy = false;
    this.browser.cancel();
  }
  /** Nobody waits for the answer any more, so the engine has to stop as well: otherwise it would save what nobody wants. */
  #callOff(): void {
    if (this.busy) {
      this.#calledOff = this.#run;
      void this.#b.call('accounts.cancel_setup', {}).catch(() => {});
    }
    this.#stop();
  }
  #refuse(problem: Problem): void {
    this.busy = false;
    this.problem = problem;
    this.refused++;
  }
}

const plain = (text: string, at: Problem['at'] = null): Problem => ({ kind: 'invalid', part: at === 'smtp_password' ? 'outgoing' : 'incoming', at, text: sentence(text), reasons: [], detail: null });
