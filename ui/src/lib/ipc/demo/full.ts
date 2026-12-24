// `?full`: someone who has used Postrider for years. Folders in folders, ten thousand contacts, keys
// of every kind, decisions about senders, more filters. All names are invented.
import type { Contact, Key, Rule, SenderEntry } from '../api.gen';
import { ME, people } from './data';

const DAY = 86_400;

export interface DemoFolder { id: number; name: string; parent: number | null; hidden?: boolean; synced?: boolean; selectable?: boolean; fixed?: boolean }
/** In the work account. */
export const folders: DemoFolder[] = [
  { id: 240, name: 'Projects', parent: null },
  { id: 241, name: 'Harbour atlas', parent: 240 },
  { id: 242, name: 'Proofs', parent: 241 },
  { id: 243, name: 'River survey', parent: 240, synced: false },
  { id: 244, name: 'Shared', parent: null, selectable: false, fixed: true },
  { id: 245, name: 'Reading room bookings', parent: 244, fixed: true },
  { id: 246, name: 'Newsletters 2019 to 2023', parent: null, hidden: true, synced: false },
];

export const rules = (label: (name: string) => number): Rule[] => [
  { id: 2, name: 'Boulder Barn', enabled: true, account_id: 1, query: 'from:news@boulderbarn.example', actions: [{ type: 'set_category', category: 'promotions' }, { type: 'mark_read' }], stop: false, position: 1, on_server: false, server_note: null },
  { id: 3, name: 'Contracts to the office', enabled: true, account_id: null, query: 'from:(dana.whitlock@oldharbour.example OR luca.moretti@portolano.example) subject:contract has:attachment', actions: [{ type: 'add_label', mailbox_id: label('Contracts') }, { type: 'star' }, { type: 'forward', to: 'office@tidewater.example' }], stop: true, position: 2, on_server: false, server_note: null },
  { id: 4, name: 'Old mailing list', enabled: false, account_id: 2, query: 'to:discuss@openmapping.example', actions: [{ type: 'archive' }], stop: false, position: 3, on_server: false, server_note: null },
];

export const senders: SenderEntry[] = [
  { sender: people.climbing[1], blocked: true, allow_images: false },
  { sender: '@meridian-cu-verify.example', blocked: true, allow_images: false },
  { sender: people.kitchen[1], blocked: false, allow_images: true },
  { sender: people.garden[1], blocked: false, allow_images: true },
];

const key = (k: Partial<Key> & Pick<Key, 'fingerprint' | 'user_ids' | 'emails'>, now: number): Key => ({
  scheme: 'open_pgp', private: false, created: now - 500 * DAY, expires: null, revoked: false, algorithm: 'Curve25519', trust: 'unverified', source: 'imported', issuer: null, issuer_trusted: k.scheme === 'smime' ? true : null, in_use: false, ...k,
});
export const keys = (now: number): Key[] => [
  key({ scheme: 'smime', fingerprint: '5D0C61F2A98B3E47D1C05B8E92F7643A0EB1D85C47A2693FE08B1D7C5A3E9640', user_ids: [ME.name], emails: [ME.work], private: true, created: now - 340 * DAY, expires: now + 25 * DAY, algorithm: 'RSA 3072', trust: 'verified', source: 'imported', issuer: 'Example Mail CA 2' }, now),
  key({ scheme: 'smime', fingerprint: 'A41F07C39E5B62D8804D7EC1953BF6A2170ECD5984B36F0A2D91E7C8563BFA04', user_ids: ['Hanna Weiss'], emails: [people.hanna[1]], expires: now + 200 * DAY, algorithm: 'P-256', source: 'message', issuer: 'Example Mail CA 2' }, now),
  key({ scheme: 'smime', fingerprint: '1B7E40D2C95F836A0E4DB17C62F8A93D5E07C1B4869AD23F70E5B8C14D96A2F3', user_ids: ['Yuki Tanaka'], emails: ['y.tanaka@portolano.example'], expires: now + 700 * DAY, algorithm: 'RSA 2048', source: 'message', issuer: 'CN=Portolano Internal CA, O=Portolano', issuer_trusted: false }, now),
  key({ fingerprint: 'E1950BC7D26A483F91C4075EB8DA26F13C7E9054', user_ids: ['Luca Moretti <luca.moretti@portolano.example>'], emails: [people.luca[1]], created: now - 1500 * DAY, expires: now - 40 * DAY, trust: 'verified' }, now),
  key({ fingerprint: '08F7D3A6512CBE94E07A6D15F3289C4BA160D7E2', user_ids: ['Yuki Tanaka <yuki.tanaka@portolano.example>'], emails: [people.yuki[1]], revoked: true, source: 'wkd' }, now),
  key({ fingerprint: 'C36E1A9F475D80B2E6F40D7139AC5E82B70416FD', user_ids: ['Kofi Mensah <kofi@mensah.example>'], emails: [people.kofi[1]], created: now - 2 * DAY, source: 'autocrypt' }, now),
  key({ fingerprint: '6B82F04E9D1735CAE2590F8BC147D36EA5F81209', user_ids: ['Meridian Credit Union <statements@meridian-cu.example>'], emails: [people.bank[1]], trust: 'rejected', source: 'message' }, now),
];

const given = 'Ada Bela Chiara Dmitri Elif Farid Greta Hugo Imani Jonas Kaisa Leandro Mira Nils Odile Pavel Quentin Rosa Soren Tamsin Ulla Viktor Wanjiru Xenia Yusuf Zora Anselm Birgit Caspar Dorothea'.split(' ');
const family = 'Abara Bergstrom Castellan Dimitrov Eklund Farrow Galanis Hollis Ibarra Jansen Kowalczyk Lindqvist Marchetti Novak Oduya Petrov Quiroga Rasmussen Santoro Thorne Ueda Vasquez Whitcombe Xiang Yilmaz Zeller Ashworth Brandvold Calloway Drummond Everhart Fairbanks Goddard Hathaway Iverson'.split(' ');
export function contacts(count: number, now: number): Contact[] {
  return Array.from({ length: count }, (_, i) => {
    const [a, b] = [given[i % given.length]!, family[Math.floor(i / given.length) % family.length]!];
    const round = Math.floor(i / (given.length * family.length));
    const middle = round ? `${String.fromCharCode(65 + (round % 26))}. ` : '';
    return {
      id: 100_000 + i, name: i % 41 === 40 ? '' : `${a} ${middle}${b}`, email: `${a}.${b}${round || ''}@${['example.org', 'example.net', 'mail.example', 'post.example'][i % 4]}`.toLowerCase(),
      frequency: i % 7, last_contact: i % 3 ? now - i * 9000 : null, saved: i % 5 < 2, allow_images: false, blocked: false, category: null,
    };
  });
}
