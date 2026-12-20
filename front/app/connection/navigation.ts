import type { NavigationTree } from '@/core/navigation'
import { privileges } from '@/core/authorize'
import { isMailNavigationVisible } from './availability'

const navigation: NavigationTree = {
  monitor: {
    children: {
      permissions: {
        label: 'permissions.title', description: 'permissions.description', icon: 'verified_user',
        order: 31, to: '/permissions',
        privileges: [privileges.PERMISSION_ACCESS, privileges.PERMISSION_DECIDE, privileges.PERMISSION_REVOKE],
      },
    },
  },
  knowledge: {
    children: {
      mailJournal: {
        label: 'nav.mailJournal',
        icon: 'mail',
        order: 16,
        to: '/mail',
        description: 'nav.mailJournal_desc',
        privileges: [privileges.MAIL_ACCESS, privileges.MAIL_EDIT],
        visible: isMailNavigationVisible,
      },
    },
  },
}

export default navigation
