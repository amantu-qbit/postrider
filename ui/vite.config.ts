import { svelte } from '@sveltejs/vite-plugin-svelte';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';
import { viteSingleFile } from 'vite-plugin-singlefile';
import { notices } from './scripts/notices.ts';

// `--mode demo` builds one self-contained HTML file with a simulated backend. In every other mode
// that backend is not even part of the bundle.
export default defineConfig(({ mode }) => {
  const demo = mode === 'demo';
  return {
    base: './',
    plugins: [svelte(), notices({ engine: !demo }), ...(demo ? [viteSingleFile()] : [])],
    resolve: { alias: { $lib: fileURLToPath(new URL('./src/lib', import.meta.url)) } },
    define: { __DEMO__: JSON.stringify(demo || mode === 'test') },
    build: {
      target: ['es2022', 'safari16.4', 'chrome111'],
      outDir: demo ? 'dist-demo' : 'dist',
      sourcemap: false,
      reportCompressedSize: true,
    },
    server: { port: 5173, strictPort: true, host: '127.0.0.1' },
    test: { environment: 'jsdom', include: ['src/**/*.test.ts'] },
  };
});
