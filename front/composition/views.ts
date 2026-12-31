import { views } from '@/core/util/viewProviders'

Object.assign(views, {
  details: () => import('./resources/resourceDetails.vue'),
  topics: () => import('./resources/resourceTopics.vue'),
  memberships: () => import('./people/personMemberships'),
  embed: () => import('./resources/resourceEmbeds.vue'),
  thumbnails: () => import('./resources/resourceThumbnails.vue'),
  references: () => import('./resources/documentResourceReferences.vue'),
  approvalDiagrams: () => import('./approvalProcessDiagram'),
} satisfies Required<typeof views>)
