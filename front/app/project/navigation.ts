import type { NavigationTree } from '@/core/navigation'

import { privileges, usePrivilegeStore } from '@/core/authorize'

const navigation: NavigationTree = {
  admin: {
    children: {
      params: {
        children: {
          projectSettings: {
            label: 'nav.project',
            description: 'project.detail.settingsDescription',
            icon: 'assignment',
            order: 15,
            to: '/project/settings',
            privileges: [privileges.PROJECT_CONFIG_EDIT],
            visible: () => usePrivilegeStore().hasAnyPrivilege([privileges.PROJECT_ACCESS, privileges.PROJECT_EDIT]),
          },
        },
      },
    },
  },
  act: {
    children: {
      project: {
        label: 'nav.project',
        description: 'nav.project_desc',
        icon: 'assignment',
        order: 25,
        to: '/project',
        privileges: [privileges.PROJECT_ACCESS, privileges.PROJECT_EDIT],
      },
    },
  },
}

export default navigation
