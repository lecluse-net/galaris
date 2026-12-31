import { defineAsyncView } from '@/core/util/facade'
import { defineAsyncComponent } from 'vue'
import { CONNECTIONS_CHANGED_EVENT } from '@/app/connection/contracts'
import { projectReference, projectUri } from '@/app/project/reference'
import { configureAccounts } from './workspace/accountProvider'
import { configureMailWorkspace } from './workspace/mailView'
import { configureProjectAttachments } from './resources/projectAttachments'
import { configureTopicSections } from './topicContributions'

const connections = async () => (await import('@/app/connection')).personalConnections
configureAccounts(CONNECTIONS_CHANGED_EVENT, {
  list: async (...args) => (await connections()).list(...args),
  users: async signal => (await connections()).users(signal),
  sharedFiles: async signal => (await connections()).sharedFiles(signal),
})
configureMailWorkspace(defineAsyncComponent(() => import('./workspace/MailWorkspace.vue')))
configureProjectAttachments({
  uri: projectUri,
  reference: projectReference,
  load: async () => (await import('@/app/project/service')).projectService,
})
configureTopicSections([{
  name: 'tasks', label: 'project.cards.tasks', icon: 'task_alt',
  privileges: ['PROJECT_ACCESS', 'PROJECT_EDIT'],
  component: defineAsyncView(() => import('@/app/project/components/ProjectTopicTasks.vue')),
}])
