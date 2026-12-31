import type { Component } from 'vue'
export interface UserTabContribution { name: string; labelKey: string; icon: string; privilege: string; component: Component; formOnly?: boolean }
export let userTabs: UserTabContribution[] = []
export function configureUserTabs(items: UserTabContribution[]) {
  userTabs = items
}
