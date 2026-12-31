import type { Component } from 'vue'

export interface ConversationPanelProps {
  objectUri?: string | null
  /** Read the latest selection after pending edits have been saved. */
  contextText?: string | (() => string | undefined)
  beforeSend?: () => Promise<boolean>
  visible?: boolean
  inDialog?: boolean
  compact?: boolean
}

export interface ConversationPanelContribution {
  component: Component
  hasDocumentConversation?: (documentId: string) => Promise<boolean>
}
export let conversationPanel: Component | undefined
export let hasDocumentConversation: ConversationPanelContribution['hasDocumentConversation']
export function configureConversationPanel(provider?: ConversationPanelContribution) {
  conversationPanel = provider?.component
  hasDocumentConversation = provider?.hasDocumentConversation
}
