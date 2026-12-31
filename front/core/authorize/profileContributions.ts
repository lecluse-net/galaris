import type { Component } from 'vue'

// Profile extensions are composed by the authorize-owned profile page.

export interface ProfileContribution {
  component: Component
  identityComponent?: Component
  order?: number
  privilege?: string
}

export let profileContributions: ProfileContribution[] = []

export function configureProfiles(items: ProfileContribution[]) {
  profileContributions = items.filter(item => Boolean(item?.component))
    .sort((left, right) => (left.order ?? 100) - (right.order ?? 100))
}
