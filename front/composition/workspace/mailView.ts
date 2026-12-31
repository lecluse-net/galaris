import type { Component } from 'vue'
export let MailWorkspace: Component
export function configureMailWorkspace(view: Component) {
  MailWorkspace = view
}
