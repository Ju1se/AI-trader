import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

// The pages call the API on their own origin. In development this server passes /v1 and
// /health on to `trade serve` (127.0.0.1:8000 unless AITRADER_API says otherwise); built,
// `trade serve --web dist` serves the pages and the API together.
const api = process.env.AITRADER_API ?? 'http://127.0.0.1:8000';

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    strictPort: true,
    proxy: { '/v1': api, '/health': api },
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    rolldownOptions: {
      output: {
        // React and its DOM change far less often than the workbench: their own chunk keeps
        // its cached copy across builds (Modern Web Guidance, performance: split vendors).
        codeSplitting: { groups: [{ name: 'vendor', test: /node_modules/ }] },
      },
    },
  },
});
