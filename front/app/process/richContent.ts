import type { RichContentContribution } from '@/core/util'
import { processResourceTarget, processReferenceHtml } from './contracts'

const service = async () => (await import('./services/processResourceService')).processResourceService

export default {
  schemes: ['process'],
  linkIcon: 'account_tree',
  search: async query => (await service()).search(query),
  target: processResourceTarget,
  embed: uri => Boolean(processResourceTarget(uri)),
  async card(uri, agentId) {
    const preview = await (await service()).preview(uri, agentId)
    return processReferenceHtml(preview.uri, preview.title, true)
  },
  href(uri) {
    const target = processResourceTarget(uri)
    if (!target) return null
    return target.kind === 'process' ? `/process/internal/${encodeURIComponent(target.id)}` : `/process/internal/run/${target.id}`
  },
} satisfies RichContentContribution
