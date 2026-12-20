import * as axios from 'axios'
import * as pinia from 'pinia'
import * as vue from 'vue'
import { loadTypescript } from './load-typescript.mjs'

export function memoryStore(service, { events = {}, window = new EventTarget(), session = () => 'synthetic', connected = vue.ref(true) } = {}) {
  const { useMemoryStore } = loadTypescript(new URL('../app/memory/stores/memoryStore.ts', import.meta.url), {
    pinia, vue, axios, '../services/memoryService': { memoryService: service },
    '@/core/api': { sessionGeneration: session, AUTH_TOKEN_CHANGED_EVENT: 'auth' },
    '@/app/document': { documentService: {} },
    '@/core/websocket': { websocket: {
      isConnected: connected, createWebsocket() {},
      onEvent(domain, action, callback) { events[`${domain}.${action}`] = callback },
      onConnect(callback) { events.connect = callback },
      offEvent(domain, action, callback) {
        const key = `${domain}.${action}`
        if (events[key] === callback) delete events[key]
      },
      offConnect(callback) { if (events.connect === callback) delete events.connect },
    } },
  }, { window })
  return useMemoryStore(pinia.createPinia())
}
