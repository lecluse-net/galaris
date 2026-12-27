import { ProjectTopicTasks } from '@/app/project/interface'

/** Topic consumers contribute panels here. Each panel reads its own authorized data. */
export const topicSections = [
  { name: 'tasks', label: 'project.cards.tasks', icon: 'task_alt', privileges: ['PROJECT_ACCESS', 'PROJECT_EDIT'], component: ProjectTopicTasks },
] as const
