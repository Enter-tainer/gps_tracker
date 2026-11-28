import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import { VitePWA } from 'vite-plugin-pwa';
import { localTrackApiPlugin } from './vite-local-api.ts';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const tmpDir = path.join(__dirname, 'node_modules', '.tmp');
fs.mkdirSync(tmpDir, { recursive: true });
process.env.TEMP = tmpDir;
process.env.TMP = tmpDir;

const basePath = process.env.VITE_BASE_PATH || '/';
const isStaticMode = process.env.VITE_STATIC_MODE === 'true';

export default defineConfig({
  base: basePath,
  root: './',
  publicDir: 'public',
  resolve: {
    extensions: ['.ts', '.tsx', '.js', '.jsx', '.mjs', '.json']
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
    minify: true,
  },
  server: {
    port: 3000,
    open: false,
  },
  plugins: [
    localTrackApiPlugin(__dirname),
    react(),
    VitePWA({
      registerType: 'autoUpdate',
      useCredentials: !isStaticMode,
      includeAssets: ['icons/favicon.ico', 'icons/apple-touch-icon-180x180.png', 'icons/icon-192.png', 'icons/icon-512.png'],
      manifest: {
        name: isStaticMode
          ? 'Traceveil — BLE Device Console'
          : 'Traceveil — Personal GPS Archive',
        short_name: isStaticMode ? 'Traceveil BLE' : 'Traceveil',
        description: isStaticMode
          ? 'Offline-ready Web Bluetooth console for Traceveil GPS tracker'
          : 'Personal GPS Fog of War visualizer and BLE tracker console',
        theme_color: '#f8fafc',
        background_color: '#f8fafc',
        display: 'standalone',
        orientation: 'any',
        scope: basePath,
        start_url: basePath,
        icons: [
          {
            src: 'icons/icon-192.png',
            sizes: '192x192',
            type: 'image/png',
            purpose: 'any maskable'
          },
          {
            src: 'icons/icon-512.png',
            sizes: '512x512',
            type: 'image/png',
            purpose: 'any maskable'
          }
        ],
        categories: ["navigation", "utilities", "travel"],
        lang: 'zh-CN',
        dir: 'ltr'
      },
      workbox: {
        globPatterns: isStaticMode
          ? ['**/*.{js,css,html,ico,png,svg,mjs,wasm}']
          : ['**/*.{js,css,ico,png,svg,mjs,wasm}'],
        navigateFallback: isStaticMode ? `${basePath}index.html` : null,
        cleanupOutdatedCaches: true,
        runtimeCaching: [
          {
            urlPattern: /^https:\/\/tiles\.openfreemap\.org\//,
            handler: 'StaleWhileRevalidate',
            options: {
              cacheName: 'openfreemap-cache',
              expiration: {
                maxEntries: 80,
                maxAgeSeconds: 60 * 60 * 24 * 7
              }
            }
          }
        ]
      },
      devOptions: {
        enabled: false
      }
    })
  ]
});
