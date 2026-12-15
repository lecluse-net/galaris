import { defineAsyncView } from '@/core/util/facade'

export const MyProjectTasks = defineAsyncView(() => import('./components/MyProjectTasks.vue'))
export const ProjectResourceCard = defineAsyncView(() => import('./components/ProjectResourceCard.vue'))
export const ProjectTopicTasks = defineAsyncView(() => import('./components/ProjectTopicTasks.vue'))
export { TaskDialog as ProjectTaskDetail } from './useTaskDialog'
export { projectReference, projectUri } from './reference'
export { projectService } from './service'
