import { defineAsyncComponent } from 'vue'
const ChatProfilePreferences = defineAsyncComponent(() => import('./components/ChatProfilePreferences.vue'))
const ChatIdentityMappings = defineAsyncComponent(() => import('./components/ChatIdentityMappings.vue'))

export default {
  component: ChatProfilePreferences,
  identityComponent: ChatIdentityMappings,
  order: 40,
  privilege: 'CHAT_ACCESS',
}
