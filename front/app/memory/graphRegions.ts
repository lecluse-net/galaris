import type { Graph3dMarker } from './graph3dScene'
import type { MemoryGraphNode } from './types'

export interface GraphRegion {
  key: string
  markers: Graph3dMarker[]
  children: GraphRegion[]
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
  const region: GraphRegion = { key, markers, span, children: [] }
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

/** One disjoint cover at a time. Zoom changes representation, never identity.
 * Quantized scale avoids rebuilding the edge buffers at every mouse movement. */
export function graphFrontier(roots: GraphRegion[], pixelScale: number, density: GraphDensity,
  opened: ReadonlySet<string>, selected: string | null): { region: GraphRegion; folded: boolean }[] {
  const result: { region: GraphRegion; folded: boolean }[] = []
  const spacing = { sparse: 230, auto: 145, dense: 85 }[density]
  function visit(region: GraphRegion): void {
    const reveal = opened.has(region.key)
    const size = region.markers.length
    const pixels = region.span * pixelScale
    const selectedHere = selected !== null && region.markers.some(marker => marker.id === selected)
    if (reveal && size <= 220 || size < 2) {
      result.push({ region, folded: false })
    } else if (region.children.length && (pixels >= spacing || reveal || selectedHere)) {
      for (const child of region.children) visit(child)
    } else {
      const folded = !reveal && !selectedHere && (region.children.length > 0 || pixels < Math.sqrt(size) * spacing / 4)
      result.push({ region, folded })
    }
  }
  for (const root of roots) {
    if (root.key === '@anchors' || root.markers.length < 24) result.push({ region: root, folded: false })
    else visit(root)
  }
  return result
}
