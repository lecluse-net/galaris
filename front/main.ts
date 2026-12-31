import './composition/views'
import './composition/contributions'
import { createApp } from 'vue'
import { createPinia } from 'pinia'
import { Quasar } from 'quasar'
import quasarUserOptions from '@/core/util/composition/quasar-user-options'
import App from './App.vue'
import { prepareDevelopmentPluginSamples, router } from '@/app/index/facade'
import i18n, { getLocale, initialLocaleReady, setLocale } from '@/core/i18n'
import '@/app/style.scss'
import './pwa/register'

async function initApp() {
    await initialLocaleReady
    await prepareDevelopmentPluginSamples()
    const app = createApp(App)

    app.use(createPinia())
    app.use(router)
    app.use(i18n)
    app.use(Quasar, quasarUserOptions)
    // Quasar installs its default pack; restore the already loaded app language.
    await setLocale(getLocale())

    app.mount('#app')
}

void initApp().catch(error => console.error('Application initialization failed', error))
