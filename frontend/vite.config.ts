import { fileURLToPath, URL } from 'node:url'
import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

// Build id lets the dashboard detect a stale tab after a deployment: the served
// `index.html` carries `glass-ui-build`, and the bundle carries the same value.
// Reuse `GLASS_BUILD_ID` when the release pipeline sets one for the master binary.
const UI_BUILD_ID =
  process.env.GLASS_BUILD_ID ||
  new Date().toISOString().replace(/[-:]/g, '').replace(/\..*$/, 'Z')

function stampBuildId(): { name: string; transformIndexHtml(html: string): string } {
  return {
    name: 'glass-ui-build-id',
    transformIndexHtml(html) {
      return html.replace(
        '<head>',
        `<head>\n  <meta name="glass-ui-build" content="${UI_BUILD_ID}">`,
      )
    },
  }
}

export default defineConfig(({ mode }) => {
  const isPages = mode === 'pages' || process.env.VITE_DEPLOY_TARGET === 'pages'
  return {
    base: isPages ? './' : '/static/',
    plugins: [vue(), stampBuildId()],
    define: {
      __UI_BUILD_ID__: JSON.stringify(UI_BUILD_ID),
    },
    resolve: {
      alias: {
        '@': fileURLToPath(new URL('./src', import.meta.url)),
      },
    },
    server: {
      port: 5173,
      proxy: {
        '/api': {
          target: 'http://127.0.0.1:8080',
          changeOrigin: true,
        },
      },
    },
    build: {
      outDir: isPages ? 'dist' : '../static',
      emptyOutDir: true,
      assetsDir: 'assets',
      sourcemap: false,
      rollupOptions: {
        output: {
          manualChunks: {
            'vendor-vue': ['vue', 'pinia'],
          },
        },
      },
    },
  }
})
