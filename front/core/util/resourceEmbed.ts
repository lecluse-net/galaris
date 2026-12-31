import { views } from './viewProviders'
import { defineAsyncView } from './asyncView'

export const ResourceEmbed = defineAsyncView(async () => {
  const provider = views.embed
  if (!provider) throw new Error('Resource embed provider unavailable')
  return (await provider()).default
})
export interface ResourceEmbedTarget {
  key: number; element: HTMLElement; card: HTMLElement; uri: string; title: string; display: 'legacy' | 'card' | 'embed'
}
