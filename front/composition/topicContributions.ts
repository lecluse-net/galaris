import type { Component } from 'vue'

interface Section {
  name: string
  label: string
  icon: string
  privileges: string[]
  component: Component
}

export let topicSections: readonly Section[] = []
export function configureTopicSections(items: readonly Section[]) {
  topicSections = items
}
