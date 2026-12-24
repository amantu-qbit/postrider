// People whose mail arrives, and the user's own contacts among them.
import { rpc, type Address, type Contact, type Message, type SenderEntry } from '$lib/ipc/client';
import { domainOf, sameAddress } from '$lib/util/address';
import { app } from './app.svelte';

/** One of the user's own addresses. */
export const isMe = (email: string): boolean => app.accounts.some((a) => sameAddress(a.email, email) || a.identities.some((i) => sameAddress(i.email, email)));

/** Everybody who wrote a message. Nearly always that is one. */
export const authors = (m: Pick<Message, 'from' | 'also_from'>): Address[] => [m.from, ...m.also_from];

/** Whether an answer to all goes to more people than one to the sender. */
export function manyToAnswer(m: Message): boolean {
  const others = new Set([...m.to, ...m.cc].map((a) => a.email.toLowerCase()).filter((email) => !isMe(email)));
  if (m.outgoing) return others.size > 1;
  for (const a of authors(m)) others.delete(a.email.toLowerCase());
  return others.size > 0;
}

/** Whether mail from there goes to Spam because the user wants it to: from this address, or from everybody at its domain. */
export function isBlocked(decided: SenderEntry[], email: string): boolean {
  const own = decided.find((d) => sameAddress(d.sender, email));
  if (own?.blocked) return true;
  // An entry that decides nothing is the exception to what holds for its domain.
  if (own && !own.allow_images) return false;
  return decided.some((d) => d.blocked && d.sender === `@${domainOf(email)}`);
}

/**
 * Everything known about exactly this address, to make a contact of it. The id is 0 if nobody has it yet. Whether mail from there
 * is blocked or may load pictures can be decided all the same, and saving a contact takes back what it does not repeat.
 */
export async function personAt(address: string): Promise<Contact> {
  const email = address.trim().toLowerCase();
  // Its words can lead to many others, and the right one can be anywhere among them.
  for (let offset = 0, total = 1; offset < total; ) {
    const page = await rpc('contacts.list', { text: email, kind: 'all', offset, limit: 500 });
    const found = page.items.find((c) => c.email.toLowerCase() === email);
    if (found) return found;
    if (page.items.length === 0) break;
    offset += page.items.length;
    total = page.total;
  }
  const decided = (await rpc('senders.list')).find((s) => s.sender.toLowerCase() === email);
  return { id: 0, name: '', email, frequency: 0, last_contact: null, saved: false, allow_images: decided?.allow_images ?? false, blocked: decided?.blocked ?? false, category: null };
}

/** Puts somebody into the user's contacts. `false`: they are there already. */
export async function addPerson(who: Address): Promise<boolean> {
  const known = await personAt(who.email);
  if (known.saved) return false;
  await rpc('contacts.save', { ...known, name: who.name || known.name, saved: true });
  return true;
}
