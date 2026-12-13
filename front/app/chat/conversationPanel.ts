import { defineAsyncComponent } from 'vue'
import type { ConversationPanelContribution } from '@/core/util'

export default {
  component: defineAsyncComponent(() => import('./components/EmbeddedConversationPanel.vue')),
  async hasDocumentConversation(documentId: string): Promise<boolean> {
    const { chatService } = await import('./services/chatService')
    return await chatService.objectConversation('document://' + documentId) !== null
  },
} satisfies ConversationPanelContribution
