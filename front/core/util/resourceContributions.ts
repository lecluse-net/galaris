import type { Component } from 'vue'
import { defineAsyncView } from './asyncView'

import { views, type ViewLoader } from './viewProviders'

async function provider(load: ViewLoader | undefined): Promise<Component> {
  if (!load) throw new Error('Resource contribution unavailable')
  return (await load()).default
}
export const ResourceThumbnail = defineAsyncView(() => provider(views.thumbnails))
export const DocumentResourceReferences = defineAsyncView(() => provider(views.references))
export const ApprovalProcessDiagram = defineAsyncView(() => provider(views.approvalDiagrams))
