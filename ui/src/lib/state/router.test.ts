import { describe, expect, it } from 'vitest';
import { INBOX, parsePath, toPath, type Route } from './router.svelte';

const mail = (view: Extract<Route, { page: 'mail' }>['view'], thread: number | null = null): Route => ({ page: 'mail', view, thread });

describe('routes survive a round trip through the URL', () => {
  it.each<[string, Route]>([
    ['inbox', mail(INBOX)],
    ['tab of one account, conversation open', mail({ type: 'role', role: 'inbox', account_id: 3, category: 'promotions' }, 91)],
    ['the all-mail folder', mail({ type: 'role', role: 'all', account_id: 1, category: null })],
    ['everything', mail({ type: 'all', account_id: null }, 5)],
    ['label', mail({ type: 'mailbox', mailbox_id: 12 }, 7)],
    ['starred', mail({ type: 'starred', account_id: null })],
    ['search with every awkward character', mail({ type: 'search', account_id: 2, query: 'from:"A/B" #50% é/t/9 ?&=' }, 4)],
    ['empty search', mail({ type: 'search', account_id: null, query: '' })],
    ['settings', { page: 'settings', tab: 'security' }],
    ['add account', { page: 'add_account' }],
  ])('%s', (_, route) => expect(parsePath(`#${toPath(route)}`)).toEqual(route));
});

it.each(['', '#', '#/', '#/nonsense', '#/inbox/t/abc', '#/box/x', '#/u//inbox', '#/inbox/t/99999999999999999999'])(
  'falls back to a list for %s', (p) => {
    const r = parsePath(p);
    expect(r.page).toBe('mail');
    expect(r.page === 'mail' && r.thread).toBeNull();
  });
it('keeps what was searched for out of the address', () => {
  const search = mail({ type: 'search', query: 'from:dana@x.example', account_id: null });
  expect(toPath(search)).toMatch(/^\/search\/\d+$/);
  // One place has one address, or going back would stop there twice.
  expect(toPath(search)).toBe(toPath({ ...search }));
  expect(parsePath('#/search/4711')).toEqual(mail(INBOX));
});
it('does not throw on a damaged search', () => expect(parsePath('#/search/%E0%A4%A')).toEqual(mail({ type: 'search', query: '', account_id: null })));
