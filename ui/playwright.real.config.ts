import { defineConfig, devices } from '@playwright/test';

// The interface with the real engine and real mail servers. It takes the testbed (`sudo testbed/up`), the built
// interface (`npm run build`) and the bridge (`cargo build -p pr-bridge`, or its path in PR_BRIDGE).
export default defineConfig({
  testDir: 'e2e/real',
  timeout: 60_000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  workers: 2,
  forbidOnly: !!process.env.CI,
  reporter: [['list']],
  outputDir: 'node_modules/.cache/playwright-real',
  use: { ...devices['Desktop Chrome'], viewport: { width: 1280, height: 800 }, trace: 'off', screenshot: 'only-on-failure', locale: 'en-GB', timezoneId: 'Europe/London' },
});
