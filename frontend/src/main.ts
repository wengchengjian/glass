import { createApp } from 'vue'
import { createPinia } from 'pinia'
import '@/styles/tokens.css'
import '@/styles/base.css'
import App from './App.vue'

async function bootstrap(): Promise<void> {
  if (import.meta.env.MODE === 'pages' || import.meta.env.VITE_DEMO_MODE === '1') {
    const { installDemoApi } = await import('./demo/mockApi')
    installDemoApi()
  }
  const app = createApp(App)
  app.use(createPinia())
  app.mount('#app')
}

void bootstrap()
