import { defineConfig, devices } from '@playwright/test';

// The interface against the demo engine, in a real browser. `PORT` keeps parallel checkouts apart.
const port = Number(process.env.PORT ?? 5174);
/** `PATIENT=1`: on a machine with a lot else to do, where a page takes seconds to load. */
const patience = process.env.PATIENT ? 6 : 1;

export default defineConfig({
  testDir: 'e2e',
  testIgnore: 'real/**',
  timeout: 15_000 * patience,
  expect: { timeout: 3_000 * patience },
  fullyParallel: true,
  workers: 2,
  forbidOnly: !!process.env.CI,
  reporter: [['list']],
  outputDir: 'node_modules/.cache/playwright',
  use: { ...devices['Desktop Chrome'], viewport: { width: 1280, height: 800 }, baseURL: `http://127.0.0.1:${port}/`, trace: 'off', locale: 'en-GB', timezoneId: 'Europe/London' },
  webServer: { command: `npx vite --mode demo --port ${port}`, url: `http://127.0.0.1:${port}/`, reuseExistingServer: !process.env.CI },
});
