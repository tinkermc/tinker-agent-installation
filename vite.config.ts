import { defineConfig } from 'vite';

export default defineConfig({
  clearScreen: false,
  css: {
    postcss: {},
  },
  server: {
    strictPort: true,
    port: 1420,
  },
});
