// Changes to an account.
import { rpc, type Account, type UpdateAccountReq } from '$lib/ipc/client';
import { app } from '$lib/state/app.svelte';
import { attempt } from '$lib/state/ui.svelte';

const nothing = { name: null, color: null, enabled: null, position: null, config: null, password: null, smtp_password: null, oauth_flow: null };
const update = (account_id: number, what: Partial<UpdateAccountReq>): Promise<Account> => rpc('accounts.update', { ...nothing, ...what, account_id });

/** Takes effect at once. If it cannot be saved, the old value comes back with an explanation. */
export function change<K extends 'name' | 'color' | 'enabled'>(account: Account, key: K, value: Account[K]): void {
  const show = (v: Account[K]) => { app.accounts = app.accounts.map((a) => (a.id === account.id ? { ...a, [key]: v } : a)); };
  const before = account[key];
  show(value);
  attempt(update(account.id, { [key]: value }).catch((e) => { show(before); throw e; }));
}
