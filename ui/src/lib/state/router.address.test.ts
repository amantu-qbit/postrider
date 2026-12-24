import { expect, it, vi } from 'vitest';

// The address is read when the module is loaded, and two of them would both answer to the same events.
it('words that somebody typed are gone from the address once they are understood', async () => {
  const words = 'from:dana@x.example';
  const typed = `#/search/${encodeURIComponent(words)}`;
  history.replaceState(null, '', typed);
  const { router } = await import('./router.svelte');
  expect(router.view).toMatchObject({ type: 'search', query: words });
  expect(location.hash).toMatch(/^#\/search\/\d+$/);

  const before = history.length;
  location.hash = '#/search/kofi';
  await vi.waitFor(() => expect(router.view).toMatchObject({ query: 'kofi' }));
  expect(location.hash).toMatch(/^#\/search\/\d+$/);
  expect(history.length).toBe(before + 1);

  // Also if a form asks first whether to go there, and the answer is no.
  router.settings('filters');
  router.hold = async () => false;
  location.hash = typed;
  await vi.waitFor(() => expect(location.hash).toBe('#/settings/filters'));
  router.hold = null;
  history.back();
  await vi.waitFor(() => expect(router.view).toMatchObject({ query: words }));
  expect(location.hash).toMatch(/^#\/search\/\d+$/);
});
