import type { Component } from 'vue'

export interface TokenActionContribution {
  name: string
  component: Component
}

export let tokenActions: TokenActionContribution[] = []
export function configureTokenActions(items: TokenActionContribution[]) {
  tokenActions = items
}
