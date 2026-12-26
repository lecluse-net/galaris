import type { Graph3dLink, Graph3dMarker, Graph3dProjection } from './graph3dScene'
import type { MemoryGraphNode } from './types'
import { graphHiddenDiameter } from './graphVisibility.ts'

export interface GraphRegion {
  key: string
  markers: Graph3dMarker[]
  children: GraphRegion[]
  center: Graph3dMarker['point']
  span: number
}

/** Split wide axes only. Cutting a nearly flat layer on its thin axis would
 * create overlapping groups at every zoom level. Coincident points terminate. */
function partition(key: string, markers: Graph3dMarker[], depth = 0): GraphRegion {
  const min = [Infinity, Infinity, Infinity], max = [-Infinity, -Infinity, -Infinity]
  for (const { point } of markers) {
    min[0] = Math.min(min[0]!, point.x); max[0] = Math.max(max[0]!, point.x)
    min[1] = Math.min(min[1]!, point.y); max[1] = Math.max(max[1]!, point.y)
    min[2] = Math.min(min[2]!, point.z); max[2] = Math.max(max[2]!, point.z)
  }
  const span = Math.max(...max.map((value, i) => value - min[i]!))
  const center = { x: (min[0]! + max[0]!) / 2, y: (min[1]! + max[1]!) / 2, z: (min[2]! + max[2]!) / 2 }
  const region: GraphRegion = { key, markers, span, center, children: [] }
  if (markers.length <= 8 || !span || depth >= 16) return region
  const mid = max.map((value, i) => value - min[i]! >= span / 2 ? (min[i]! + value) / 2 : Infinity)
  const octants = new Map<number, Graph3dMarker[]>()
  for (const marker of markers) {
    const { x, y, z } = marker.point
    const index = Number(x >= mid[0]!) + 2 * Number(y >= mid[1]!) + 4 * Number(z >= mid[2]!)
    if (!octants.has(index)) octants.set(index, [])
    octants.get(index)!.push(marker)
  }
  if (octants.size > 1) for (const [index, group] of octants) {
    region.children.push(partition(`${key}/${index}`, group, depth + 1))
  }
  return region
}

export function graphRegions(markers: Graph3dMarker[], nodes: readonly MemoryGraphNode[]): GraphRegion[] {
  const byId = new Map(nodes.map(node => [node.id, node]))
  const layers = new Map<string, Graph3dMarker[]>()
  for (const marker of markers) {
    const node = byId.get(marker.id)!
    const directory = node.entity_kind === 'directory'
    const share = directory ? node.resource_scheme ?? node.resource_uri?.split('://')[0] : ''
    // Preserve entry points, folded semantic anchors and rare types independently.
    const key = marker.grouped || directory && marker.priority >= 40 ? '@anchors' : `${node.entity_kind}:${share}`
    if (!layers.has(key)) layers.set(key, [])
    layers.get(key)!.push(marker)
  }
  return [...layers].map(([key, group]) => partition(key, group))
}

export type GraphDensity = 'sparse' | 'auto' | 'dense'

/** Leave a visible segment between projected symbols, including enlarged
 * population markers. Only screen coordinates change, never the saved layout. */
export function spaceGraphMarkers(points: readonly Graph3dProjection[], width: number, height: number, selected: string | null) {
  const cells = new Map<number, Graph3dProjection[]>()
  const gap = 12
  const cellSize = points.reduce((size, p) => Math.max(size, p.size + gap), 32)
  // Keep the selected point fixed. Stable order prevents depth swaps from
  // exchanging the positions of two nearly coincident markers.
  const ordered = [...points].sort((a, b) => Number(b.id === selected) - Number(a.id === selected) || a.id.localeCompare(b.id))
  for (const point of ordered) {
    const { x, y } = point
    for (let attempt = 0; attempt <= 64; attempt++) {
      const radius = 24 * Math.sqrt(attempt)
      const px = x + radius * Math.cos(attempt * 2.4), py = y + radius * Math.sin(attempt * 2.4)
      if (attempt && (px < 6 || py < 6 || px > width - 6 || py > height - 6)) continue
      const cx = Math.floor(px / cellSize), cy = Math.floor(py / cellSize)
      const neighbors: Graph3dProjection[] = []
      let blocked = false
      for (let i = cx - 1; i <= cx + 1 && !blocked; i++) for (let j = cy - 1; j <= cy + 1; j++) {
        for (const other of cells.get(i * 65536 + j) ?? []) {
          const distance = Math.max(Math.abs(px - other.x), Math.abs(py - other.y))
          if (distance < 20) { blocked = true; break }
          if (distance < (point.size + other.size) / 2 + gap) neighbors.push(other)
        }
      }
      if (blocked) continue
      point.x = px; point.y = py
      for (const other of neighbors) {
        const room = Math.max(Math.abs(px - other.x), Math.abs(py - other.y)) - gap
        const scale = Math.min(1, (2 * room - 16) / Math.max(1, point.size + other.size - 16))
        point.size = 8 + (point.size - 8) * scale
        other.size = 8 + (other.size - 8) * scale
      }
      const key = cx * 65536 + cy
      if (!cells.has(key)) cells.set(key, [])
      cells.get(key)!.push(point)
      break
    }
  }
}

// Keep a repeatable order independent of pagination and of adjacent names/IDs.
function sampleRank(id: string): number {
  let value = 2166136261
  for (let i = 0; i < id.length; i++) value = Math.imul(value ^ id.charCodeAt(i), 16777619)
  return Math.imul(value ^ (value >>> 16), 0x9e3779b1) >>> 0
}

const fullBranch = 100
const minimumRatio = 0.05
const exponent = Math.log(minimumRatio) / Math.log(10_000 / fullBranch)

/** Power interpolation keeps the number shown nondecreasing as a branch grows. */
export function siblingRatio(count: number): number {
  if (count <= fullBranch) return 1
  if (count >= 10_000) return minimumRatio
  return (count / fullBranch) ** exponent
}

/** Count distinct children once per data change, independently of camera movement. */
export function crowdedChildren(links: readonly Graph3dLink[]): [string, ReadonlySet<string>][] {
  const children = new Map<string, Set<string>>()
  for (const { source, target, suggested } of links) {
    if (suggested || source === target) continue
    if (!children.has(source)) children.set(source, new Set())
    children.get(source)!.add(target)
  }
  return [...children].filter(([, ids]) => ids.size > fullBranch)
}

export function crowdedBranches(children: ReturnType<typeof crowdedChildren>, representatives: ReadonlyMap<string, string>) {
  const groups = new Map<string, Set<string>>()
  for (const [parent, ids] of children) {
    const key = representatives.get(parent) ?? parent
    const existing = groups.get(key)
    if (existing) for (const id of ids) existing.add(id)
    else groups.set(key, new Set(ids))
  }
  const branches = new Map<string, { ids: string[]; budget: number }>()
  for (const [parent, ids] of groups) {
    const budget = ids.size * siblingRatio(ids.size)
    const symbols = new Set([...ids].map(id => representatives.get(id) ?? id))
    symbols.delete(parent)
    if (symbols.size <= Math.min(fullBranch, Math.round(budget))) continue
    const ordered = [...symbols].map(id => ({ id, rank: sampleRank(id) }))
      .sort((a, b) => a.rank - b.rank || a.id.localeCompare(b.id)).map(item => item.id)
    branches.set(parent, { ids: ordered, budget })
  }
  return branches
}

/** Large branches have their own sampling budget and camera depth. Other
 * markers share space progressively as more individuals come into view. */
export function omittedSiblings(branches: ReturnType<typeof crowdedBranches>, points: ReadonlyMap<string, Graph3dProjection>,
  markers: ReadonlyMap<string, Graph3dMarker>, selected: string | null, fitDistance: number, density: GraphDensity,
  previous: ReadonlySet<string> = new Set(), individuals = points.size, retained?: ReadonlySet<string>): Set<string> {
  const omitted = new Set<string>()
  // An unrelated 101st marker must not suddenly evict every close pair.
  const crowding = Math.min(1, Math.max(0, individuals / fullBranch - 1))
  if (!branches.size && !crowding) return omitted
  const occupied = new Map<number, { x: number; y: number; radius: number; retainedRadius: number }[]>()
  const kept = new Set<string>()
  const padding = { sparse: 14, auto: 6, dense: 1 }[density]
  // Cells only narrow the search. Crossing a cell boundary during a pan
  // must not change the result of a collision test.
  function reserve(point: Graph3dProjection, clearance: number): boolean {
    const marker = markers.get(point.id)!
    // Reserve room for the population badge before computing the visible set.
    const mass = branches.get(point.id)?.ids.length ?? marker.grouped + marker.hiddenMass
    const radius = graphHiddenDiameter(point.size, mass) / 2 + padding + 3
    // Keep an existing pair while the symbols themselves still fit.
    // spaceGraphMarkers adapts their enlarged badges to the available room.
    const retainedRadius = previous.has(point.id) ? point.size / 2 + padding : 0
    const left = Math.floor((point.x - radius) / 64), right = Math.floor((point.x + radius) / 64)
    const top = Math.floor((point.y - radius) / 64), bottom = Math.floor((point.y + radius) / 64)
    if (clearance) for (let y = top; y <= bottom; y++) for (let x = left; x <= right; x++) {
      for (const other of occupied.get(y * 65536 + x) ?? []) {
        const gap = clearance * (retainedRadius && other.retainedRadius
          ? retainedRadius + other.retainedRadius : radius + other.radius)
        if (Math.abs(point.x - other.x) < gap && Math.abs(point.y - other.y) < gap) return false
      }
    }
    const rect = { x: point.x, y: point.y, radius, retainedRadius }
    for (let y = top; y <= bottom; y++) for (let x = left; x <= right; x++) {
      const key = y * 65536 + x
      const cell = occupied.get(key)
      if (cell) cell.push(rect)
      else occupied.set(key, [rect])
    }
    kept.add(point.id)
    return true
  }
  if (selected && points.has(selected)) reserve(points.get(selected)!, 0)
  // During approach, perspective can bring two visible endpoints together.
  // Keep them both. The spacing pass separates them on screen. Only newcomers
  // compete for the remaining room and the remaining places in each branch.
  if (retained) for (const id of retained) {
    const point = points.get(id)
    if (point && id !== selected) reserve(point, 0)
  }
  // Small branches share the same screen space. Keep the nearest marker
  // within each priority level, leaving sampled children for their own budget.
  const sampled = new Set<string>()
  for (const { ids } of branches.values()) for (const id of ids) sampled.add(id)
  const independent = [...points.values()].filter(p => !sampled.has(p.id) && !kept.has(p.id))
  const depthRank = (p: Graph3dProjection) => p.depth * (previous.has(p.id) ? 0.9 : 1)
  if (crowding) independent.sort((a, b) =>
    markers.get(b.id)!.priority - markers.get(a.id)!.priority || depthRank(b) - depthRank(a) || a.id.localeCompare(b.id))
  for (const point of independent) {
    if (!reserve(point, crowding)) omitted.add(point.id)
  }
  for (const [parent, { ids, budget }] of branches) {
    let visible = 0, depth = 0, reserved = 0
    for (const id of ids) {
      const point = points.get(id)
      if (point) {
        visible++
        depth -= point.depth
        if (kept.has(id)) reserved++
      }
    }
    const zoom = Math.max(1, fitDistance * visible / Math.max(1, depth))
    // Apply the sample to the part of the branch in frame. Off-screen
    // siblings must not donate their entire allowance to the visible slice.
    const sample = visible * Math.min(1, budget / ids.length * Math.sqrt(zoom))
    // Even well-spaced nodes share one link origin. Limit the fan of rays
    // independently of screen resolution and of the size of the whole graph.
    const limit = { sparse: 70, auto: 100, dense: 150 }[density]
    const capacity = limit * (1 + Math.min(0.4, Math.log2(zoom) / 10))
    const target = Math.min(Math.round(capacity), Math.max(1, Math.round(sample)))
    const clearance = visible <= target ? crowding : 1
    let remaining = target - reserved
    let pins = 8
    // Keep the stable sample until space actually runs out. Newly visible
    // siblings may fill vacancies without displacing the rest of the branch.
    for (const id of ids) {
      if (remaining <= 0) break
      if (!previous.has(id) || kept.has(id)) continue
      const point = points.get(id)
      if (point && reserve(point, clearance)) {
        remaining--
        omitted.delete(id)
      }
    }
    for (const id of ids) {
      if (id === selected || kept.has(id)) continue
      const point = points.get(id)
      if (!point) {
        if (points.has(parent) && pins-- <= 0) omitted.add(id)
      } else if (remaining > 0 && reserve(point, clearance)) {
        remaining--
        omitted.delete(id)
      } else {
        omitted.add(id)
      }
    }
    // A population badge can cover the entire branch, particularly on a
    // restored view. Give the first real child room in the spacing pass.
    if (visible && remaining === target && kept.has(parent)) {
      const id = ids.find(id => previous.has(id) && points.has(id)) ?? ids.find(id => points.has(id))!
      reserve(points.get(id)!, 0)
      omitted.delete(id)
    }
  }
  return omitted
}

/** Decide each region at its own camera depth. A small retreat after crossing
 * the threshold should not immediately fold the cells that just opened. */
export function graphFrontier(roots: GraphRegion[], pixelScale: (center: GraphRegion['center']) => number,
  density: GraphDensity, opened: ReadonlySet<string>, selected: string | null,
  previouslyFolded?: ReadonlySet<string>,
  retained?: { ids: ReadonlySet<string>; groups: ReadonlyMap<string, string> }): { region: GraphRegion; folded: boolean }[] {
  const result: { region: GraphRegion; folded: boolean }[] = []
  const spacing = { sparse: 230, auto: 145, dense: 85 }[density]
  // Keep the previous logarithmic zoom margin (about 7%) at each boundary.
  const foldSpacing = spacing * 2 ** -0.1
  // Opening a branch can repartition an entire layer. Keep visible individuals
  // distinct and never merge two visible groups into a single symbol on zoom.
  function needsDetail(region: GraphRegion): boolean {
    if (!retained && selected === null) return false
    let group: string | undefined
    for (const { id } of region.markers) {
      if (id === selected || retained?.ids.has(id)) return true
      const previous = retained?.groups.get(id)
      if (!previous || !retained?.ids.has(previous)) continue
      if (group && previous !== group) return true
      group = previous
    }
    return false
  }
  function visit(region: GraphRegion, wasVisible: boolean): void {
    const reveal = opened.has(region.key)
    const size = region.markers.length
    const pixels = region.span * pixelScale(region.center)
    const wasOpen = wasVisible && !previouslyFolded?.has(region.key)
    const threshold = wasOpen ? foldSpacing : spacing
    if (reveal && size <= 220 || size < 2) {
      result.push({ region, folded: false })
      return
    }
    const enoughSpace = pixels >= (region.children.length ? threshold : Math.sqrt(size) * threshold / 4)
    const expand = reveal || enoughSpace || needsDetail(region)
    if (region.children.length && expand) {
      for (const child of region.children) visit(child, wasOpen)
    } else {
      result.push({ region, folded: !expand })
    }
  }
  for (const root of roots) {
    if (root.key === '@anchors' || root.markers.length < 24) result.push({ region: root, folded: false })
    else visit(root, previouslyFolded !== undefined)
  }
  return result
}
