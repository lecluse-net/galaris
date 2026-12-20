import { GraphBranchLayout, type GraphPoint } from './graphBranches.ts'
import type { GraphBranch } from './graphBranches.ts'
import type { MemoryGraphEdge, MemoryGraphNode } from './types'
import { graphNodeLevel, GRAPH_DEPTH_STEP } from './graph3dHierarchy.ts'

export interface GraphPoint3d extends GraphPoint { z: number }
export interface Graph3dLayoutRequest {
  generation: number
  nodes: MemoryGraphNode[]
  edges: MemoryGraphEdge[]
  branches: GraphBranch[]
  positions: [string, GraphPoint][]
  depths?: [string, number][]
  points?: [string, GraphPoint3d][]
}
export interface Graph3dLayoutResult {
  generation: number
  positions: [string, GraphPoint][]
  points: [string, GraphPoint3d][]
}

function depthSeed(id: string): number {
  let hash = 2166136261
  for (let i = 0; i < id.length; i++) hash = Math.imul(hash ^ id.charCodeAt(i), 16777619)
  return (hash >>> 0) / 0xffffffff - 0.5
}

/** Legacy pages use the same rear hemispheres as the server layout. */
export function layoutGraph3d(request: Graph3dLayoutRequest): Graph3dLayoutResult {
  const layout = new GraphBranchLayout()
  for (const [id, point] of request.positions) layout.positions.set(id, point)
  layout.update(request.nodes, request.branches, request.edges)
  const retainedDepths = new Map(request.depths)
  const byId = new Map(request.nodes.map(node => [node.id, node]))
  const points = new Map<string, GraphPoint3d>()
  const retained = new Map(request.points)
  for (const node of request.nodes) {
    const point = layout.positions.get(node.id)!
    points.set(node.id, retained.get(node.id) ?? { x: point.x, y: -point.y,
      z: retainedDepths.get(node.id) ?? -graphNodeLevel(node) * GRAPH_DEPTH_STEP
        + depthSeed(node.id) * Math.max(240, Math.hypot(point.x, point.y) * 1.4) })
  }
  // Follow confirmed resource parentage without treating the whole graph as a
  // tree. Cycles and multiple parents are resolved deterministically for display.
  const saved = new Set(request.positions.map(([id]) => id))
  const children = new Map<string, { saved: string[]; incoming: string[] }>()
  const parents = new Map<string, string>()
  const candidates = [...request.edges].filter(edge => !edge.suggested && edge.source_item_id !== edge.target_item_id
    && byId.has(edge.source_item_id) && byId.has(edge.target_item_id))
    .sort((a, b) => Number(b.relation_type === 'parent_of') - Number(a.relation_type === 'parent_of')
      || graphNodeLevel(byId.get(a.source_item_id)!) - graphNodeLevel(byId.get(b.source_item_id)!)
      || a.source_item_id.localeCompare(b.source_item_id))
  for (const edge of candidates) {
    const source = byId.get(edge.source_item_id)!, target = byId.get(edge.target_item_id)!
    if (parents.has(target.id) || edge.relation_type !== 'parent_of' && graphNodeLevel(source) >= graphNodeLevel(target)) continue
    parents.set(edge.target_item_id, edge.source_item_id)
  }
  for (const branch of request.branches) {
    for (const id of branch.memberIds) if (!parents.has(id)) parents.set(id, branch.anchorId)
  }
  for (const [child, parent] of parents) {
    if (retained.has(child)) continue
    // Reconstruct an XY-only visit separately from newly discovered siblings.
    if (!children.has(parent)) children.set(parent, { saved: [], incoming: [] })
    const batches = children.get(parent)!
    const batch = saved.has(child) ? batches.saved : batches.incoming
    batch.push(child)
  }
  const queue = request.nodes.filter(node => retained.has(node.id) || !parents.has(node.id)).map(node => node.id)
  for (let index = 0; index < queue.length; index++) {
    const id = queue[index]!
    const batches = children.get(id)
    if (!batches) continue
    const parent = points.get(id)!
    for (const siblings of [batches.saved, batches.incoming]) {
      if (!siblings.length) continue
      siblings.sort()
      const phase = depthSeed(siblings[0]!) * 2 * Math.PI
      const radius = 220 + 55 * Math.sqrt(siblings.length)
      for (const [i, child] of siblings.entries()) {
        queue.push(child)
        const area = (i + 0.5) / siblings.length
        const angle = phase + i * Math.PI * (3 - Math.sqrt(5))
        const lateral = radius * Math.sqrt(area)
        const x = parent.x + lateral * Math.cos(angle), y = parent.y - lateral * Math.sin(angle)
        layout.positions.set(child, { x, y: -y })
        points.set(child, { x, y, z: retainedDepths.get(child) ?? parent.z - radius * Math.sqrt(1 - area) })
      }
    }
  }
  return { generation: request.generation, positions: [...layout.positions],
    points: [...points] }
}
