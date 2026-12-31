import '/composition/views.ts'
import '/composition/contributions.ts'
import { createApp, h, nextTick, shallowRef } from 'vue'
import { createPinia, disposePinia } from 'pinia'
import { createMemoryHistory, createWebHistory, createRouter } from 'vue-router'
import { Quasar, QLayout, QPageContainer, Dialog, Notify, Loading, Meta } from 'quasar'
import quasarUserOptions, { useBrowserTheme } from '/core/util/composition/quasar-user-options.ts'
import { getThemeMode, toQuasarDark } from '/core/theme.ts'
import { i18n, setLocale, initialLocaleReady } from '/core/i18n/index.ts'
import { useAuthStore } from '/core/user/stores/authStore.ts'
import { useHelpStore } from '/core/user/stores/helpStore.ts'
import { contextHelpKey } from '/core/util/contextHelp.ts'
import { provideSignedInAvatar } from '/core/user/signedInAvatar.ts'
import { usePrivilegeStore } from '/core/authorize/stores/privilegeStore.ts'
import { useAuthorizeStore } from '/core/authorize/stores/authorizeStore.ts'
import { websocket } from '/core/websocket.ts'
import 'quasar/src/css/index.sass'
import '@quasar/extras/material-icons/material-icons.css'
import '/app/style.scss'
import '/core/util/solaireTheme.ts'

const errors = []
await initialLocaleReady
window.testApp = {
  errors,
  mount(options) {
    // Keep the asynchronous mount rooted while Chromium evaluates lazy imports.
    this.pendingMount = this.mountComponent(options)
    return this.pendingMount
  },
  async mountComponent({ component, props = {}, slots = {}, setProps = [], containerStyle = {}, route = '/', browserHistory = false, authenticated = true, dark = toQuasarDark(getThemeMode()), locale = 'en', user = {}, role = null, shell = false, connected = false }) {
    this.unmount?.()
    errors.length = 0
    const pinia = createPinia()
    // disposePinia stops effect scopes but does not call per-store cleanup hooks.
    const stores = new Set()
    pinia.use(({ store }) => { stores.add(store) })
    const app = createApp({
      setup() { useBrowserTheme(); provideSignedInAvatar() },
      render: () => shellComponent ? h(shellComponent) : h(QLayout, {}, () => h(QPageContainer, { style: containerStyle }, renderTarget)),
    })
    app.use(pinia)
    const router = createRouter({
      history: browserHistory ? createWebHistory() : createMemoryHistory(),
      routes: [{ path: '/:pathMatch(.*)*', name: 'component', component: { render: () => null } }],
    })
    await router.push(route)
    const auth = useAuthStore(pinia)
    if (authenticated) {
      auth.$patch({ token: 'component-test', user: { id: 1, email: 'test@example.invalid', display_name: 'Test User', language: locale, document_library_mode: 'folders', ...user } })
    }
    const authorize = useAuthorizeStore(pinia)
    authorize.activeRole = role
    const privileges = usePrivilegeStore(pinia)
    await privileges.loadPrivileges()
    await setLocale(locale)
    const target = (await import(/* @vite-ignore */ `/${component}`)).default
    for (const name of setProps) props[name] = new Set(props[name])
    const currentProps = shallowRef(props)
    const targetRef = shallowRef()
    const events = []
    const listeners = Object.fromEntries((Array.isArray(target.emits) ? target.emits : Object.keys(target.emits ?? {})).map(name => [
      `on${name[0].toUpperCase()}${name.slice(1)}`,
      (...args) => {
        events.push({ name, value: args[0], args })
        if (name.startsWith('update:')) currentProps.value = { ...currentProps.value, [name.slice(7)]: args[0] }
      },
    ]))
    const renderTarget = () => h(target, { ...currentProps.value, ...listeners, ref: targetRef },
      Object.fromEntries(Object.entries(slots).map(([name, paragraphs]) => [name, () => paragraphs.map(text => h('p', text))])))
    const shellComponent = shell ? (await import('/app/index/components/MainLayout.vue')).default : null
    if (shellComponent) {
      router.addRoute({ path: '/:pathMatch(.*)*', name: 'component', component: { render: renderTarget } })
      await router.replace({ path: router.currentRoute.value.path, query: router.currentRoute.value.query, force: true })
    }
    app.config.errorHandler = error => errors.push(String(error.stack ?? error))
    app.use(router).use(i18n).use(Quasar, {
      ...quasarUserOptions,
      plugins: { Dialog, Notify, Loading, Meta },
      config: { ...quasarUserOptions.config, dark },
    })
    app.provide(contextHelpKey, useHelpStore(pinia))
    if (connected) {
      const socket = websocket.createWebsocket()
      for (const listener of socket.listeners('connect')) listener()
    }
    app.mount('#app')
    Object.assign(this, {
      pinia, router, auth, authorize, privileges, events,
      notify(options) { app.config.globalProperties.$q.notify(options) },
      async setProps(values) { currentProps.value = { ...currentProps.value, ...values }; await nextTick() },
      async invoke(name, ...args) { const result = await targetRef.value[name](...args); await nextTick(); return result },
      async navigate(value) { await router.push(value); await nextTick() },
      async dark(value) { app.config.globalProperties.$q.dark.set(value); await nextTick() },
      async patchStore(modulePath, exportName, state) {
        const module = await import(/* @vite-ignore */ `/${modulePath}`)
        module[exportName](pinia).$patch(state)
        await nextTick()
      },
      async emitSocket(name, payload) {
        for (const callback of websocket.socket?.listeners(name) ?? []) callback(payload)
        await nextTick()
      },
      unmount() {
        app.unmount()
        for (const store of stores) store.$dispose()
        stores.clear()
        disposePinia(pinia)
      },
    })
    await nextTick()
  },
}
