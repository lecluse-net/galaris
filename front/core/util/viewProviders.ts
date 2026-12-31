import type { Component } from 'vue'
import type { PersonMembershipProvider } from './personMemberships'
import type { ResourceDetailProvider } from './resourceDetail'
import type { ResourceTopicsProvider } from './resourceTopics'

export type ViewLoader = () => Promise<{ default: Component }>

interface ViewProviders {
  details: () => Promise<ResourceDetailProvider>
  topics: () => Promise<ResourceTopicsProvider>
  memberships: () => Promise<PersonMembershipProvider>
  embed: ViewLoader
  thumbnails: ViewLoader
  references: ViewLoader
  approvalDiagrams: ViewLoader
}

// Both the application and the component harness bind views before mounting.
export const views: Partial<ViewProviders> = {}
