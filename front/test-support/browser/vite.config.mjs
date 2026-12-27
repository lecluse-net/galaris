import { fileURLToPath } from 'node:url'
import { execFile } from 'node:child_process'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { join } from 'node:path'
import { promisify } from 'node:util'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'
import { quasar, transformAssetUrls } from '@quasar/vite-plugin'
import { developmentWorkerRecovery } from '../../pwa/developmentWorkerRecovery.ts'
import { documentRuntimeLibraries } from '../../core/util/composition/vite/documentRuntimeLibraries.ts'
import { localeCatalogs } from '../../core/util/composition/vite/localeCatalogs.ts'

const runFile = promisify(execFile)
const drawingFixture = {
  name: 'installed-drawing-fixture',
  configureServer(server) {
    let compiled
    server.middlewares.use('/test-support/drawing-module.mjs', (_request, response, next) => {
      compiled ??= (async () => {
        const directory = await mkdtemp('/tmp/drawing-fixture-')
        try {
          const compiler = fileURLToPath(new URL('../../plugins/sample/drawing/build.mjs', import.meta.url))
          await runFile(process.execPath, [compiler, directory])
          return await readFile(join(directory, 'frontend/sample.drawing-bundle.mjs'))
        } finally {
          await rm(directory, { recursive: true, force: true })
        }
      })()
      void compiled.then(content => {
        response.setHeader('Content-Type', 'text/javascript')
        response.end(content)
      }, next)
    })
  },
}

// Install an obsolete cached shell once; subsequent update requests reach Vite.
const legacyWorkerRequests = new Set()
const legacyWorkerFixture = {
  name: 'legacy-worker-fixture',
  configureServer(server) {
    server.middlewares.use((req, res, next) => {
      if (!req.url?.startsWith('/sw.js?legacy-fixture=') || legacyWorkerRequests.has(req.url)) return next()
      legacyWorkerRequests.add(req.url)
      res.setHeader('Content-Type', 'application/javascript')
      res.setHeader('Cache-Control', 'no-store')
      res.end(`
        const cacheName = 'workbox-precache-v2-' + self.registration.scope;
        self.addEventListener('install', event => event.waitUntil((async () => {
          const cache = await caches.open(cacheName);
          await cache.put('/test-support/browser/index.html', new Response('<h1>Old application</h1>', {
            headers: { 'Content-Type': 'text/html' }
          }));
          await self.skipWaiting();
        })()));
        self.addEventListener('activate', event => event.waitUntil(self.clients.claim()));
        self.addEventListener('fetch', event => {
          if (event.request.mode === 'navigate') {
            event.respondWith(caches.open(cacheName).then(cache => cache.match('/test-support/browser/index.html')));
          }
        });
      `)
    })
  },
}

// A component host only: no application bootstrap, backend proxy or production route.
export default defineConfig({
  define: { 'import.meta.env.VITE_BUILD_VERSION': JSON.stringify('test-release') },
  root: fileURLToPath(new URL('../..', import.meta.url)),
  envDir: fileURLToPath(new URL('.', import.meta.url)),
  cacheDir: '/tmp/galaris-component-vite',
  resolve: { alias: { '@': fileURLToPath(new URL('../..', import.meta.url)) } },
  plugins: [
    localeCatalogs(),
    documentRuntimeLibraries(),
    legacyWorkerFixture,
    drawingFixture,
    developmentWorkerRecovery(),
    vue({ template: { transformAssetUrls } }),
    quasar({ sassVariables: fileURLToPath(new URL('../../core/util/composition/quasar-variables.sass', import.meta.url)) }),
  ],
  optimizeDeps: {
    entries: ['test-support/browser/index.html'],
    noDiscovery: true,
    include: ['vue', 'pinia', 'quasar', 'quasar/dist/quasar.client.js', 'quasar/lang/en-US', 'quasar/lang/fr', 'quasar/lang/zh-CN',
      '@tiptap/core', '@tiptap/vue-3', '@tiptap/starter-kit', '@tiptap/extension-table',
      '@tiptap/extension-text-style', '@tiptap/extension-text-align', '@tiptap/extension-highlight',
      '@tiptap/extension-subscript', '@tiptap/extension-superscript', '@tiptap/extension-link',
      '@tiptap/pm/state', '@tiptap/pm/view', '@tiptap/pm/history',
      'vue-router', 'vue-i18n', 'axios', 'jwt-decode', 'socket.io-client', 'marked', 'qrcode', 'echarts', 'three',
      'highlight.js/lib/common', 'highlight.js/lib/core', 'highlight.js/lib/languages/xml', 'highlight.js/lib/languages/javascript', 'highlight.js/lib/languages/css',
      'three/addons/controls/OrbitControls.js', 'three/addons/libs/meshopt_decoder.module.js',
      'three/addons/loaders/GLTFLoader.js', 'three/addons/loaders/OBJLoader.js', 'three/addons/loaders/PLYLoader.js', 'three/addons/loaders/STLLoader.js'],
  },
  server: { host: '0.0.0.0', port: 8000, strictPort: true, hmr: false },
})
