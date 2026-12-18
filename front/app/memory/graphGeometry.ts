import type { MemoryGraphPage, MemoryGraphNode, MemoryGraphEdge } from './types'
import type { Graph3dLayoutResult } from './graph3dLayout'

type Link = [string, string | number, string | number, string, number, boolean]
export type GraphResponse = MemoryGraphPage | (Omit<MemoryGraphPage, 'edges'> & {
  xyz: [number, number, number][]
  links: Link[]
})

/** Legacy pages keep XY and go through the worker. Geometry uses the same
 * lateral axes as storage. Only the Three.js world inverts the Y axis. */
export function graphPage(response: GraphResponse): MemoryGraphPage {
  if (!('xyz' in response)) return response
  const { xyz, links, nodes, ...page } = response
  const endpoint = (key: string | number): string => typeof key === 'number' ? nodes[key]!.id : key
  const edges = links.map(([id, source, target, relation_type, confidence, suggested]): MemoryGraphEdge => ({
    id, source_item_id: endpoint(source), target_item_id: endpoint(target), relation_type, confidence, suggested,
  }))
  for (const [i, node] of nodes.entries()) {
    const point = xyz[i]
    if (point?.length === 3 && point.every(value => Number.isFinite(value) && Math.abs(value) <= 1e15)) {
      node.position_3d = point
    }
  }
  return { ...page, nodes, edges }
}

export function serverLayout(nodes: readonly MemoryGraphNode[], generation: number): Graph3dLayoutResult | null {
  const points: Graph3dLayoutResult['points'] = []
  for (const node of nodes) {
    if (!node.position_3d) return null
    const [x, y, z] = node.position_3d
    points.push([node.id, { x, y: -y, z }])
  }
  return { generation, positions: [], points }
}
