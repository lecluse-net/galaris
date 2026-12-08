import type { NavigationTree } from '@/core/navigation'
import { privileges } from '@/core/authorize'

const navigation: NavigationTree = {
  monitor: {
    children: {
      work_items: {
        label: 'nav.work',
        description: 'nav.work_desc',
        icon: 'monitor_heart',
        order: 10,
        to: '/work',
        privileges: [privileges.WORK_ACCESS, privileges.WORK_EDIT, privileges.CONVERSATION_ACCESS, privileges.CONVERSATION_CONTROL, privileges.VOICE_HISTORY_ACCESS, privileges.VOICE_HISTORY_CONTROL, privileges.LLM_CALL_ACCESS, privileges.LLM_CALL_CONTROL, privileges.PROCESS_READ, privileges.PROCESS_ADMIN],
      }
    }
  }
}

export default navigation
