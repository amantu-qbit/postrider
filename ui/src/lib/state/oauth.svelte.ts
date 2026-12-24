// Signing in through the browser: the engine opens the page of the provider, and an event says when the
// user is done there. Used when an account is added, and when one changes or has to sign in again.
import { rpc, RpcError, type AccountConfig, type ApiError, type AppEvent, type OAuthClient, type OAuthProvider, type OAuthStartRes } from '$lib/ipc/client';
import { put } from '$lib/util/clients';
import { sameProvider } from '$lib/util/provider';
import { app } from './app.svelte';

export interface Engine {
  call: typeof rpc;
  on(listener: (e: AppEvent) => void): () => void;
  /** The client ids that the user has entered. */
  clients(): readonly OAuthClient[];
  saveClients(clients: OAuthClient[]): Promise<void>;
}
export const engine: Engine = {
  call: rpc,
  on: (listener) => app.on(listener),
  clients: () => app.settings.oauth_clients,
  saveClients: (oauth_clients) => app.save({ oauth_clients }),
};

/** The servers were not asked or not reached, so the permission can be used once more. */
const NOT_USED: readonly RpcError['kind'][] = ['network', 'timeout', 'certificate', 'tls_required', 'rate_limited', 'protocol'];
/** What a permission is good for: one person at one provider. The engine knows which servers it covers. */
const keyOf = (email: string, config: AccountConfig): string => JSON.stringify([email, config.sign_in, config.incoming.protocol]);

export class BrowserSignIn {
  /** The page that was opened, to open it again or to copy it. `null` while nothing is waited for. */
  url = $state<string | null>(null);
  /** The last attempt got as far as the browser. */
  opened = false;

  #engine: Engine;
  #flow: string | null = null;
  #run = 0;
  #finish: ((e: ApiError | null) => void) | null = null;
  /** A permission that has not been used, for the next attempt. */
  #left: { flow: string; key: string } | null = null;

  constructor(use: Engine = engine) {
    this.#engine = use;
  }

  /** Resolves with the flow for `accounts.add` or `accounts.update`. Rejects as `cancelled` after `cancel()`. */
  start(email: string, config: AccountConfig): Promise<string> {
    return this.#open(() => this.#engine.call('accounts.oauth_start', { email, config }));
  }
  /** The same for the calendars of an account, which have a sign-in of their own. */
  startCalendars(account_id: number): Promise<string> {
    return this.#open(() => this.#engine.call('calendars.oauth_start', { account_id }));
  }
  async #open(ask: () => Promise<OAuthStartRes>): Promise<string> {
    this.cancel();
    this.opened = false;
    const run = ++this.#run;
    // The answer may be here before the reply to the call, if the browser still knows the user.
    const answers = new Map<string, ApiError | null>();
    const off = this.#engine.on((e) => {
      if (e.type !== 'oauth') return;
      if (e.flow === this.#flow) this.#finish?.(e.error);
      else answers.set(e.flow, e.error);
    });
    try {
      const { flow, auth_url } = await ask();
      if (run !== this.#run) {
        this.#drop(flow);
        throw cancelled();
      }
      this.#flow = flow;
      this.url = auth_url;
      this.opened = true;
      const error = await new Promise<ApiError | null>((resolve) => {
        this.#finish = resolve;
        if (answers.has(flow)) resolve(answers.get(flow)!);
      });
      if (error) throw new RpcError(error);
      return flow;
    } finally {
      off();
      if (run === this.#run) this.#clear();
    }
  }

  cancel(): void {
    const [flow, finish] = [this.#flow, this.#finish];
    this.#run++;
    this.#clear();
    if (flow === null) return;
    this.#drop(flow);
    finish?.(cancelled());
  }

  // ── Permissions ──

  /** The permission that an earlier attempt could not use, if it is good for this one. From here on it belongs to that. */
  take(email: string, config: AccountConfig): string | null {
    if (this.#left?.key !== keyOf(email, config)) return null;
    const { flow } = this.#left;
    this.#left = null;
    return flow;
  }
  /** An attempt has failed. The permission is kept for the next one, unless it has been refused itself. */
  failed(flow: string, email: string, config: AccountConfig, error: RpcError): void {
    if (NOT_USED.includes(error.kind)) this.#left = { flow, key: keyOf(email, config) };
    else this.giveBack(flow);
  }
  /** The engine holds a permission until it is used. One that nobody needs any more should not stay there. */
  giveBack(flow = this.#left?.flow): void {
    this.#left = null;
    if (flow) this.#drop(flow);
  }

  // ── Registrations ──

  /** The client id that the user has entered for a provider. */
  client(provider: OAuthProvider): OAuthClient | null {
    return this.#engine.clients().find((c) => sameProvider(c.provider, provider)) ?? null;
  }
  saveClient(client: OAuthClient): Promise<void> {
    return this.#engine.saveClients(put(this.#engine.clients(), null, client));
  }
  /** The provider knows neither this build nor the user's own registration. Where nobody can say, the attempt will tell. */
  async isStranger(provider: OAuthProvider): Promise<boolean> {
    if (this.client(provider)) return false;
    const known = await this.#engine.call('accounts.oauth_providers', {}).catch(() => []);
    return known.find((p) => sameProvider(p.provider, provider))?.available === false;
  }

  #clear(): void {
    this.#flow = this.#finish = this.url = null;
  }
  /** Nobody waits for it any more, so it does not matter whether the engine still knows it. */
  #drop(flow: string): void {
    void this.#engine.call('accounts.oauth_cancel', { flow }).catch(() => {});
  }
}
const cancelled = () => new RpcError({ kind: 'cancelled', message: '' });
