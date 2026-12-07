import type { LLMCall } from './types'
import { solaire, solaireColors } from '@/core/util/facade'

export interface LlmWorkColor {
  name: string
  hex: string
}

export const LLM_WORK_COLORS: readonly LlmWorkColor[] = solaireColors.map(color => ({
  name: `solaire-${color}`, hex: solaire[color].accent,
}))

export function callWorkKey(call: LLMCall): string {
  if (call.work_id) return `work:${call.work_id}`
  if (call.process_run_id) return `process:${call.process_run_id}`
  if (call.agent_id) return `agent:${call.agent_id}`
  return `system:${call.call_type}`
}

/**
 * Assigns one color per work item while treating consecutive visible work_items as
 * neighbours. The greedy pass starts at a stable hash-derived palette index,
 * then skips colors already used by adjacent work_items.
 */
export function assignWorkColors(sections: readonly LLMCall[][]): Map<string, LlmWorkColor> {
  const neighbours = new Map<string, Set<string>>()
  const orderedKeys: string[] = []
  const seen = new Set<string>()

  for (const calls of sections) {
    let previousKey: string | undefined
    for (const call of calls) {
      const key = callWorkKey(call)
      if (!seen.has(key)) {
        seen.add(key)
        orderedKeys.push(key)
      }
      if (previousKey && previousKey !== key) {
        addNeighbour(neighbours, previousKey, key)
        addNeighbour(neighbours, key, previousKey)
      }
      previousKey = key
    }
  }

  const assignments = new Map<string, LlmWorkColor>()
  for (const key of orderedKeys) {
    const unavailable = new Set(
      [...(neighbours.get(key) || [])]
        .map(neighbour => assignments.get(neighbour)?.name)
        .filter((name): name is string => Boolean(name)),
    )
    const start = stableHash(key) % LLM_WORK_COLORS.length
    const color = [...LLM_WORK_COLORS.slice(start), ...LLM_WORK_COLORS.slice(0, start)]
      .find(candidate => !unavailable.has(candidate.name)) || LLM_WORK_COLORS[start]
    assignments.set(key, color)
  }
  return assignments
}

function addNeighbour(neighbours: Map<string, Set<string>>, key: string, neighbour: string): void {
  if (!neighbours.has(key)) neighbours.set(key, new Set())
  neighbours.get(key)?.add(neighbour)
}

function stableHash(value: string): number {
  let hash = 0
  for (let index = 0; index < value.length; index += 1) {
    hash = ((hash << 5) - hash + value.charCodeAt(index)) | 0
  }
  return Math.abs(hash)
}
