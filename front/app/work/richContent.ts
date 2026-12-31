import { api } from '@/core/api'
import type { RichContentContribution } from '@/core/util'
import type { Work } from './types'
import { referenceId, referenceCardHtml, referenceDate, referenceStatus } from '@/core/util/facade'
const idFrom = (uri: string) => referenceId(uri, 'work', '/work', 'work_id')
const service = async () => (await import('./services/workService')).workService

export default {
  schemes: ['galaris'],
  linkIcon: 'psychology',
  canonical(value) { const id = idFrom(value); return id ? `galaris://work/${id}` : null },
  async search(query, formatting) {
    const { getWorkDisplayStatus } = await import('./services/workStatusService')
    const { data } = await api.get<{ items: Work[] }>('/work/recent', { params: { limit: 50, q: query } })
    return data.items.filter(work => work.label.toLocaleLowerCase().includes(query.toLocaleLowerCase())).map(work => ({ uri: `galaris://work/${work.id}`, title: work.label, context: [formatting.t('work.tabs.work'), referenceDate(work.created_at, formatting), referenceStatus('work.status', getWorkDisplayStatus(work), formatting)].filter(Boolean).join(' · ') }))
  },
  href(uri) { const id = idFrom(uri); return id ? `/work?work_id=${id}` : null },
  target(uri, title = '', agentId = null) {
    const id = idFrom(uri)
    return id ? { kind: 'work', id, title, agentId } : null
  },
  async title(uri) { const id = idFrom(uri); return id ? (await (await service()).getById(id)).label : uri },
  async card(uri, _agentId, formatting) {
    const id = idFrom(uri)
    if (!id) throw new Error('Invalid Work reference')
    const { work, agent } = await (await service()).getByIdWithAgent(id)
    const { getWorkDisplayStatus, pauseBadge } = await import('./services/workStatusService')
    const pause = pauseBadge(work)
    return referenceCardHtml(`galaris://work/${id}`, work.label, [
      agent ? `${agent.first_name} ${agent.last_name}`.trim() : work.agent_id ? formatting.t('work.list.agentId', { id: work.agent_id }) : formatting.t('work.list.noAgent'),
      referenceDate(work.created_at, formatting), referenceStatus('work.status', getWorkDisplayStatus(work), formatting), pause && formatting.t(pause.labelKey),
    ])
  },
} satisfies RichContentContribution
