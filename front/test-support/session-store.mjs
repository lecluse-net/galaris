import * as vue from 'vue'
import * as axios from 'axios'
import { loadTypescript } from './load-typescript.mjs'

export function sessionStoreScope(window = new EventTarget(), sessionGeneration = () => 'synthetic-session') {
  return loadTypescript(new URL('../core/util/sessionStore.ts', import.meta.url), {
    vue, axios, '@/core/api': { AUTH_TOKEN_CHANGED_EVENT: 'auth', sessionGeneration },
  }, { window })
}
