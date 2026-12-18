import { defineConfig } from 'vitest/config'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'

// The screens live in ui/ and build to dist/ at the repo root, which is
// where src-tauri/tauri.conf.json expects to find them. The same file
// configures the unit tests, so the tests see the app exactly as built.
export default defineConfig({
  root: 'ui',
  plugins: [react(), tailwindcss()],
  clearScreen: false,
  server: { port: 5173, strictPort: true },
  preview: { port: 4173, strictPort: true },
  build: {
    outDir: '../dist',
    emptyOutDir: true,
    // The window has no network, so nothing may be fetched from elsewhere.
    assetsInlineLimit: 0,
  },
  test: {
    environment: 'jsdom',
    setupFiles: ['./src/test/setup.ts'],
    include: ['src/**/*.test.{ts,tsx}'],
    restoreMocks: true,
    coverage: {
      provider: 'v8',
      include: ['src/**/*.{ts,tsx}'],
      exclude: ['src/**/*.test.{ts,tsx}', 'src/test/**', 'src/main.tsx'],
      reportsDirectory: '../node_modules/.coverage/ui',
    },
  },
})
