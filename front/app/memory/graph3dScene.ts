import {
  Box3, BufferAttribute, Color, DynamicDrawUsage, Frustum, InstancedBufferAttribute,
  InstancedBufferGeometry, Matrix4, Mesh, MOUSE, PerspectiveCamera, Quaternion,
  Scene, ShaderMaterial, Vector2, Vector3, WebGLRenderer,
} from 'three'
import { OrbitControls } from 'three/addons/controls/OrbitControls.js'
import type { GraphPoint3d } from './graph3dLayout'
import {
  crowdedBranches, crowdedChildren, graphFrontier, graphRegions, omittedSiblings, spaceGraphMarkers,
  type GraphRegion, type GraphDensity,
} from './graphRegions'
import { fitGraph3d } from './graph3dCamera'
import { graphHiddenDiameter, graphHiddenItems, type GraphHiddenItems } from './graphVisibility'
import type { MemoryGraphNode, MemoryGraphEdge } from './types'
import { Graph3dGlyphs } from './graph3dGlyphs'
import { markerVertexShader, markerFragmentShader, linkVertexShader, linkFragmentShader } from './graph3dShaders'

const overviewDirection = new Vector3(0, 0.45, 1).normalize()

export interface Graph3dMarker {
  id: string
  title: string
  point: GraphPoint3d
  color: string
  symbol: string
  borderColor: string
  selectedBorderColor: string
  borderWidth: number
  size: number
  shape: number
  opacity: number
  priority: number
  grouped: number
  hiddenMass: number
}
export interface Graph3dLink {
  source: string; target: string; type: string; color: string; suggested: boolean
  width: number; opacity: number; curvature: number; overviewStyle: { width: number; opacity: number }
}
export interface Graph3dCamera { position: [number, number, number]; target: [number, number, number]; layout_version?: number }
export interface Graph3dProjection { id: string; x: number; y: number; depth: number; size: number; near: boolean; fog: number; compact?: boolean }
export interface Graph3dPreview { url: string; aspect: number }
interface SpatialCell {
  bounds: Box3
  displayed: Graph3dMarker[]
  members?: Graph3dMarker[]
}
interface Graph3dRepresentation {
  nodes: readonly MemoryGraphNode[]
  edges: readonly MemoryGraphEdge[]
  representatives: ReadonlyMap<string, string>
}
interface OrbitGesture {
  x: number
  y: number
  pivot: Vector3
  position: Vector3
  target: Vector3
  right: Vector3
  phi: number
}
interface MarkerPaint {
  fill: [number, number, number]
  border: [number, number, number, number]
  selectedBorder: [number, number, number, number]
}
interface LinkPaint extends Pick<MemoryGraphEdge, 'source_item_id' | 'target_item_id' | 'relation_type' | 'suggested'> {
  edges: Graph3dLink[]
  curvature: number
  attributes: Record<string, number[]>
  chunks: number
}

/** Owns one WebGL context; no per-node Mesh, Vue component or raycast. Scene
 * marker buffers follow data; link buffers also follow adaptive subdivision.
 * Camera frames compact visible instances and
 * use a screen grid for picking. Labels and authorized previews are bounded. */
export class MemoryGraphScene {
  private readonly renderer: WebGLRenderer
  private readonly scene = new Scene()
  private readonly camera = new PerspectiveCamera(45, 1, 0.001, 100_000)
  private readonly controls: OrbitControls
  private readonly geometry = new InstancedBufferGeometry()
  private readonly material: ShaderMaterial
  private readonly mesh: Mesh
  private readonly glyphs = new Graph3dGlyphs(() => this.schedule())
  private readonly linkGeometry = new InstancedBufferGeometry()
  private readonly linkMaterial = new ShaderMaterial({ vertexShader: linkVertexShader, fragmentShader: linkFragmentShader,
    transparent: true, depthWrite: false, uniforms: {
      viewport: { value: new Vector2(1, 1) }, densityGain: { value: 1 }, detailed: { value: 0 } } })
  private readonly links: Mesh
  private linkOverview = true
  private readonly overlay: HTMLDivElement
  private readonly center = new Vector3()
  private readonly boundsCenter = new Vector3()
  private readonly fitDirection = new Vector3()
  private fitPoints: GraphPoint3d[] = []
  private fitDirty = true
  private readonly projected = new Vector3()
  private readonly colors = new Color()
  private readonly markerPaints = new WeakMap<Graph3dMarker, MarkerPaint>()
  private readonly frustum = new Frustum()
  private readonly clipMatrix = new Matrix4()
  private cells: SpatialCell[] = []
  private regions: GraphRegion[] = []
  private density: GraphDensity = 'auto'
  private readonly neighbors = new Set<string>()
  private foldedCells = new Set<string>()
  private readonly openedCells = new Set<string>()
  private readonly proxyCells = new Map<string, string>()
  private readonly displayById = new Map<string, Graph3dMarker>()
  private sourceLinks: Graph3dLink[] = []
  private linkPaints: LinkPaint[] = []
  private largeBranches: ReturnType<typeof crowdedChildren> = []
  private crowded: ReturnType<typeof crowdedBranches> = new Map()
  private linkBuffersDirty = true
  private visibleLinks = 0
  private frontierDirty = true
  private spatialGrouped = 0
  private readonly buckets = new Map<string, Graph3dProjection[]>()
  private readonly elements = new Map<string, HTMLDivElement>()
  private readonly images = new Map<string, HTMLImageElement>()
  private markers: Graph3dMarker[] = []
  private byId = new Map<string, Graph3dMarker>()
  private projections = new Map<string, Graph3dProjection>()
  private readonly edgeMarkers = new Map<string, Graph3dProjection>()
  private readonly edgeSlots = new Set<number>()
  private capacity = 0
  private linkCapacity = 0
  private width = 1
  private height = 1
  private fitDistance = 1
  private frame: number | null = null
  private disposed = false
  private suspended = false
  private cameraChanged = true
  private paints = 0
  private pointer: { pointerId: number; x: number; y: number; lastX: number; lastY: number;
    nodeId: string | null; moved: boolean; orbit: OrbitGesture | null } | null = null
  private readonly touchPointers = new Map<number, { x: number; y: number }>()
  private navigationDepth: number | null = null
  private navigating = false
  private zoomingIn = false
  private overview = true
  private checkRestoredView = false
  private selected: string | null = null
  private previews = new Map<string, Graph3dPreview>()
  private ink = '#222222'
  private onCamera: () => void
  private readonly onSelect: (id: string) => void
  private readonly onFailure: () => void
  private readonly groupTitle: (count: number) => string
  private readonly hiddenTitle: (title: string, count: number, compact?: boolean) => string
  private representation: Graph3dRepresentation = { nodes: [], edges: [], representatives: new Map() }
  private representatives = new Map<string, string>()
  private visibilityNodes: Parameters<typeof graphHiddenItems>[0] = []
  private hiddenItems: GraphHiddenItems = { mass: new Map(), count: new Map(), hiddenCount: 0, unloadedCount: 0 }
  private visibilityDirty = true
  private displayedIds = new Set<string>()
  private representationEdges: Parameters<typeof graphHiddenItems>[1] = []

  constructor(private readonly host: HTMLElement, callbacks: {
    camera: () => void; select: (id: string) => void; failure: () => void; groupTitle: (count: number) => string
    hiddenTitle: (title: string, count: number, compact?: boolean) => string
  }) {
    this.onCamera = callbacks.camera
    this.onSelect = callbacks.select
    this.onFailure = callbacks.failure
    this.groupTitle = callbacks.groupTitle
    this.hiddenTitle = callbacks.hiddenTitle
    this.renderer = new WebGLRenderer({ antialias: false, alpha: true, powerPreference: 'high-performance' })
    // Both renderers reveal the same viewport gradients and grid underneath.
    this.renderer.setClearAlpha(0)
    this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, window.innerWidth < 1024 ? 1.5 : 2))
    this.renderer.domElement.setAttribute('aria-hidden', 'true')
    host.append(this.renderer.domElement)
    this.geometry.setAttribute('position', new BufferAttribute(new Float32Array([
      -0.5, -0.5, 0, 0.5, -0.5, 0, 0.5, 0.5, 0, -0.5, 0.5, 0,
    ]), 3))
    this.geometry.setIndex([0, 1, 2, 0, 2, 3])
    this.material = new ShaderMaterial({ vertexShader: markerVertexShader, fragmentShader: markerFragmentShader, transparent: true, depthWrite: false,
      uniforms: { viewport: { value: new Vector2(1, 1) }, glyphAtlas: { value: this.glyphs.texture } } })
    this.mesh = new Mesh(this.geometry, this.material)
    this.mesh.frustumCulled = false
    this.mesh.renderOrder = 1
    this.scene.add(this.mesh)
    // Each instance is a four-segment chunk of a curve. Long projected links
    // use more chunks, while short links keep a single lightweight instance.
    const stations: number[] = [], indices: number[] = []
    for (let i = 0; i <= 4; i++) stations.push(i / 4, -0.5, 0, i / 4, 0.5, 0)
    for (let i = 0; i < 4; i++) {
      const a = i * 2, b = (i + 1) * 2
      indices.push(a, b, b + 1, a, b + 1, a + 1)
    }
    this.linkGeometry.setAttribute('position', new BufferAttribute(new Float32Array(stations), 3))
    this.linkGeometry.setIndex(indices)
    this.linkGeometry.instanceCount = 0
    this.links = new Mesh(this.linkGeometry, this.linkMaterial)
    this.links.frustumCulled = false
    this.scene.add(this.links)
    this.overlay = document.createElement('div')
    this.overlay.className = 'memory-graph-3d-overlay'
    Object.assign(this.overlay.style, { position: 'absolute', inset: '0', overflow: 'hidden', pointerEvents: 'none' })
    host.append(this.overlay)
    this.controls = new OrbitControls(this.camera, this.renderer.domElement)
    this.controls.enableDamping = false
    this.controls.enableRotate = true
    // Navigation moves camera and target together, so it can pass the pivot.
    this.controls.enableZoom = false
    this.controls.minDistance = 0
    this.controls.maxDistance = Infinity
    this.controls.addEventListener('change', this.changed)
    this.renderer.domElement.addEventListener('pointerdown', this.pointerDown, true)
    this.renderer.domElement.addEventListener('pointermove', this.pointerMove, true)
    this.renderer.domElement.addEventListener('pointerup', this.pointerUp, true)
    this.renderer.domElement.addEventListener('pointercancel', this.pointerCancel, true)
    this.renderer.domElement.addEventListener('lostpointercapture', this.pointerCancel, true)
    this.renderer.domElement.addEventListener('wheel', this.wheel, { capture: true, passive: false })
    this.renderer.domElement.addEventListener('webglcontextlost', this.contextLost)
    host.addEventListener('keydown', this.keydown)
    this.resize()
  }

  get isOverview(): boolean { return this.overview }
  // The closest point sets the travel speed, even at extreme magnification.
  // It can leave the viewport at any time, so it cannot drive graph detail.
  private get navigationZoom(): number {
    if (this.controls.target.distanceTo(this.center) < 0.001
      && Math.abs(this.camera.position.distanceTo(this.center) - this.fitDistance) < this.fitDistance / 100_000) return 1
    return Math.max(1, this.fitDistance / Math.max(this.camera.near, this.navigationDepth ?? this.camera.position.distanceTo(this.controls.target)))
  }
  get view(): Graph3dCamera {
    return { position: this.camera.position.toArray(), target: this.controls.target.toArray(), layout_version: 2 }
  }
  get visible(): ReadonlyMap<string, Graph3dProjection> { return this.projections }
  get groupedCount(): number { return this.spatialGrouped }
  get hiddenCount(): number { return this.hiddenItems.hiddenCount }
  private cameraZ(point: GraphPoint3d): number {
    const matrix = this.camera.matrixWorldInverse.elements
    return matrix[2]! * point.x + matrix[6]! * point.y + matrix[10]! * point.z + matrix[14]!
  }
  private get viewZoom(): number {
    return this.fitDistance / Math.max(this.camera.near, -this.cameraZ(this.center))
  }
  zoomAt(id: string): number {
    const marker = this.byId.get(id)
    return marker ? this.fitDistance / Math.max(this.camera.near, -this.cameraZ(marker.point)) : 0
  }
  spacingAt(id: string, distance: number): number {
    const point = this.projections.get(id)
    return point ? distance * this.height / (2 * Math.tan(this.camera.fov * Math.PI / 360) * Math.max(this.camera.near, -point.depth)) : 0
  }

  setData(markers: Graph3dMarker[], links: Graph3dLink[], bounds: Iterable<GraphPoint3d>, fit: boolean, representation: Graph3dRepresentation, preserveView = false): void {
    this.cameraChanged = true
    this.renderer.domElement.title = ''
    this.representation = representation
    this.visibilityDirty = true
    if (!markers.length) this.openedCells.clear()
    this.markers = [...markers].sort((a, b) => b.priority - a.priority || a.id.localeCompare(b.id))
    this.byId = new Map(markers.map(marker => [marker.id, marker]))
    this.sourceLinks = links
    this.largeBranches = crowdedChildren(links)
    this.frontierDirty = true
    if (!markers.length) {
      this.pointer = null; this.touchPointers.clear(); this.navigationDepth = null
      this.geometry.instanceCount = 0
      this.projections.clear(); this.buckets.clear()
      this.overlay.replaceChildren(); this.elements.clear(); this.images.clear()
      this.renderer.clear()
    }
    this.regions = graphRegions(this.markers, representation.nodes)
    this.cells = []
    if (markers.length > this.capacity) {
      // Three.js caches the instance limit on first draw. Release the old
      // bindings before replacing attributes so later pages render in full.
      this.geometry.dispose()
      this.capacity = 2 ** Math.ceil(Math.log2(Math.max(16, markers.length)))
      for (const [name, components] of [['center', 2], ['tint', 3], ['appearance', 4], ['border', 4], ['glyph', 2], ['borderWidth', 1]] as const) {
        this.geometry.setAttribute(name, new InstancedBufferAttribute(new Float32Array(this.capacity * components), components).setUsage(DynamicDrawUsage))
      }
    }
    this.fitPoints = [...bounds]
    this.fitDirty = true
    const navigationScale = this.fitDistance
    const direction = fit ? overviewDirection.clone() : this.camera.position.clone().sub(this.controls.target).normalize()
    this.updateFit(direction)
    if (preserveView && !fit) {
      this.overview = false
      this.fitDistance = navigationScale
      this.fitDirty = true
    }
    if (fit || this.overview) this.frameFit(direction)
    else this.schedule()
  }

  setTheme(ink: string): void {
    this.ink = ink
    this.schedule()
  }
  setSelected(id: string | null): void {
    if (this.selected === id) return
    this.selected = id
    this.frontierDirty = true
    this.schedule()
  }
  setDensity(density: GraphDensity): void {
    if (this.density === density) return
    this.density = density
    this.zoomingIn = false
    this.openedCells.clear()
    this.displayedIds.clear()
    this.frontierDirty = true
    this.schedule()
  }
  setPreviews(previews: Map<string, Graph3dPreview>): void { this.previews = previews; this.schedule() }
  setSymbols(symbols: ReadonlyMap<string, string>): void {
    let changed = false
    for (const [id, symbol] of symbols) {
      const marker = this.byId.get(id)
      if (marker && marker.symbol !== symbol) { marker.symbol = symbol; changed = true }
    }
    if (changed) { this.frontierDirty = true; this.schedule() }
  }
  restore(view: Graph3dCamera): void {
    if (view.layout_version !== 2) { this.fit(); return }
    this.overview = false
    this.camera.position.fromArray(view.position); this.controls.target.fromArray(view.target)
    const direction = this.camera.position.clone().sub(this.controls.target).normalize()
    this.updateFit(direction)
    // Stored overview cameras from the previous spherical fit can be farther
    // away than the new maximum. Keep free-navigation poses, update overviews.
    if ((this.controls.target.distanceTo(this.center) < 0.001 || this.controls.target.distanceTo(this.boundsCenter) < 0.001)
      && this.camera.position.clone().sub(this.center).dot(direction) >= this.fitDistance * (1 - 1e-5)) {
      this.frameFit(direction)
      return
    }
    this.controls.update()
    this.checkRestoredView = true
    this.schedule()
  }
  fit(): void {
    this.frameFit(overviewDirection.clone())
  }
  private updateFit(direction: Vector3): void {
    if (direction.lengthSq() < 1e-12) direction.copy(overviewDirection)
    if (!this.fitDirty && direction.distanceToSquared(this.fitDirection) < 1e-12) return
    let diameter = 0
    for (const marker of this.markers) diameter = Math.max(diameter, graphHiddenDiameter(marker.size, marker.hiddenMass))
    for (const { markers: group, key } of this.regions) {
      if (key === '@anchors' || group.length < 24) continue
      const base = group.reduce((sum, marker) => Math.max(sum, marker.size), 0)
      diameter = Math.max(diameter, graphHiddenDiameter(base, group.length))
    }
    const result = fitGraph3d(this.fitPoints, this.width, this.height, direction, diameter * 1.1 * 1.12 / 2 + 4)
    this.center.set(result.center.x, result.center.y, result.center.z)
    this.boundsCenter.set(result.boundsCenter.x, result.boundsCenter.y, result.boundsCenter.z)
    this.fitDistance = result.distance
    this.fitDirection.copy(direction)
    this.fitDirty = false
    this.camera.near = this.fitDistance / 100_000_000
    this.camera.far = this.fitDistance * 8
    this.camera.updateProjectionMatrix()
  }
  private frameFit(direction: Vector3): void {
    this.updateFit(direction)
    this.zoomingIn = false
    this.overview = true
    this.openedCells.clear()
    this.frontierDirty = true
    if (this.selected && this.proxyCells.has(this.selected)) this.selected = null
    this.controls.target.copy(this.center)
    this.camera.position.copy(this.center).addScaledVector(direction, this.fitDistance)
    this.controls.update(); this.schedule()
  }
  focus(id: string): void {
    const marker = this.byId.get(id) ?? this.displayById.get(id)
    if (!marker) return
    this.overview = false
    const offset = this.camera.position.clone().sub(this.controls.target)
    this.controls.target.set(marker.point.x, marker.point.y, marker.point.z)
    this.camera.position.copy(this.controls.target).add(offset.setLength(Math.min(offset.length(), 900, this.fitDistance / 3)))
    this.controls.update(); this.schedule()
  }
  zoomBy(factor: number, pointer?: { x: number; y: number }): void {
    if (!Number.isFinite(factor) || factor <= 0 || factor === 1) return
    if (this.overview && factor < 1) return
    this.overview = false
    const forward = this.controls.target.clone().sub(this.camera.position).normalize()
    let direction = forward, distance = this.navigationDepth ?? this.fitDistance / 10
    if (pointer) {
      const rect = this.host.getBoundingClientRect()
      const tangent = Math.tan(this.camera.fov * Math.PI / 360)
      // Build the ray in camera space, without subtracting large world positions.
      // Translating both camera and target along it preserves the point under the
      // cursor and the viewing direction, even while passing through its plane.
      direction = new Vector3((2 * (pointer.x - rect.left) / this.width - 1) * tangent * this.camera.aspect,
        (1 - 2 * (pointer.y - rect.top) / this.height) * tangent, -1).applyQuaternion(this.camera.quaternion).normalize()
      const id = this.pick(pointer.x, pointer.y)
      const pointed = id && this.projections.get(id)
      if (pointed) distance = Math.max(this.camera.near, -pointed.depth)
    }
    const floor = this.fitDistance / 1000
    // The minimum step crosses a nearby object's plane rather than approaching
    // it forever. In empty space, navigation continues at a usable world speed.
    const axialTravel = factor > 1 ? Math.max(floor, distance * (1 - 1 / factor)) : Math.min(-floor, distance * (1 - 1 / factor))
    const travel = axialTravel / direction.dot(forward)
    this.camera.position.addScaledVector(direction, travel)
    this.controls.target.addScaledVector(direction, travel)
    if (factor < 1) {
      const back = forward.clone().negate()
      this.updateFit(back)
      if (this.camera.position.clone().sub(this.center).dot(back) >= this.fitDistance) {
        this.frameFit(back)
        return
      }
    }
    this.zoomingIn = factor > 1
    this.navigating = true
    try { this.controls.update() } finally { this.navigating = false }
    this.schedule()
  }
  resize(): void {
    this.zoomingIn = false
    const fitting = this.overview
    const rect = this.host.getBoundingClientRect()
    this.width = Math.max(1, rect.width); this.height = Math.max(1, rect.height)
    this.camera.aspect = this.width / this.height
    this.fitDirty = true
    this.frontierDirty = true
    const direction = this.camera.position.clone().sub(this.controls.target).normalize()
    this.updateFit(direction)
    this.renderer.setSize(this.width, this.height)
    this.material.uniforms.viewport!.value.set(this.width, this.height)
    this.linkMaterial.uniforms.viewport!.value.set(this.width, this.height)
    if (fitting && this.markers.length) this.frameFit(direction)
    this.schedule()
  }
  suspend(value: boolean): void {
    this.suspended = value
    this.controls.enabled = !value
    if (value) { this.pointer = null; this.touchPointers.clear() }
    if (value && this.frame !== null) { cancelAnimationFrame(this.frame); this.frame = null }
    if (!value) this.schedule()
  }
  private changed = (): void => {
    // Keep the zoom decision across repaints of the same camera pose.
    if (!this.navigating) this.zoomingIn = false
    this.checkRestoredView = false
    this.cameraChanged = true
    // Panning the fitted overview stays centered. Free navigation beyond the
    // graph must not be mistaken for an overview just because it is far away.
    if (this.overview && !this.navigating && !(this.pointer?.moved && this.pointer.orbit)) {
      this.openedCells.clear()
      const shift = this.center.clone().sub(this.controls.target)
      this.controls.target.copy(this.center); this.camera.position.add(shift)
    }
    this.schedule()
  }
  private schedule(): void {
    if (this.disposed || this.suspended || this.frame !== null) return
    this.frame = requestAnimationFrame(() => {
      this.frame = null
      this.paint()
      if (this.cameraChanged) { this.cameraChanged = false; this.onCamera() }
    })
  }

  private groupPoint(center: GraphPoint3d, members: Graph3dMarker[]): GraphPoint3d | null {
    if (this.frustum.containsPoint(this.projected.set(center.x, center.y, center.z))) return center
    // At the edge of a short viewport the center can leave before the
    // group's members. Only move its screen representative, never its layout.
    const visible = new Vector3()
    let count = 0
    for (const { point } of members) {
      if (!this.frustum.containsPoint(this.projected.set(point.x, point.y, point.z))) continue
      visible.add(this.projected)
      count++
    }
    return count ? visible.divideScalar(count) : null
  }

  private paint(): void {
    this.camera.updateMatrixWorld()
    this.clipMatrix.copy(this.camera.projectionMatrix)
    this.frustum.setFromProjectionMatrix(this.clipMatrix.multiply(this.camera.matrixWorldInverse))
    const previousLinks = this.linkPaints
    this.updateFrontier()
    const nearIds = new Set<string>()
    for (const point of this.projections.values()) if (point.near) nearIds.add(point.id)
    this.projections.clear(); this.buckets.clear()
    const centers = this.geometry.getAttribute('center') as InstancedBufferAttribute | undefined
    const tints = this.geometry.getAttribute('tint') as InstancedBufferAttribute | undefined
    const appearances = this.geometry.getAttribute('appearance') as InstancedBufferAttribute | undefined
    const borders = this.geometry.getAttribute('border') as InstancedBufferAttribute | undefined
    const glyphs = this.geometry.getAttribute('glyph') as InstancedBufferAttribute | undefined
    const borderWidths = this.geometry.getAttribute('borderWidth') as InstancedBufferAttribute | undefined
    const clippedGroups: Graph3dProjection[] = []
    let count = 0, represented = 0, closestDepth = Infinity, individuals = 0
    for (const cell of this.cells) {
      if (!this.frustum.intersectsBox(cell.bounds)) continue
      for (const marker of cell.displayed) {
        const p = cell.members ? this.groupPoint(marker.point, cell.members) : marker.point
        if (!p) continue
        this.projected.set(p.x, p.y, p.z).project(this.camera)
        if (this.projected.z < -1 || this.projected.z > 1) continue
        const x = (this.projected.x + 1) * this.width / 2, y = (1 - this.projected.y) * this.height / 2
        if (x < 0 || x > this.width || y < 0 || y > this.height) continue
        // Bound perspective scaling so distant nodes remain pickable during flight.
        const depth = this.cameraZ(p)
        closestDepth = Math.min(closestDepth, -depth)
        const perspective = this.fitDistance / Math.max(this.camera.near, -depth)
        const near = perspective >= (nearIds.has(marker.id) ? 1.65 : 1.8)
        if (!marker.grouped) individuals++
        const depthScale = perspective * perspective
        const size = Math.max(8, marker.size * Math.min(1.1, Math.max(0.32, 0.62 * depthScale)))
        const projection = { id: marker.id, x, y, depth, size, near, fog: 0 }
        if (p === marker.point) this.projections.set(marker.id, projection)
        else clippedGroups.push(projection)
      }
    }
    // Keep keyboard traversal on the in-frame nodes before groups whose
    // centers are already outside the viewport.
    for (const point of clippedGroups) this.projections.set(point.id, point)
    const retained = this.zoomingIn ? this.zoomMarkers(previousLinks) : undefined
    const omitted = omittedSiblings(this.crowded, this.projections, this.displayById, this.selected,
      this.overview ? 0 : this.fitDistance, this.density, this.overview ? undefined : this.displayedIds, individuals, retained)
    for (const id of omitted) this.projections.delete(id)
    if (this.checkRestoredView) {
      this.checkRestoredView = false
      // Only recover empty views on restoration, never during free navigation.
      if (this.markers.length && !this.projections.size) {
        this.fit()
        return
      }
    }
    if (this.visibilityDirty || this.projections.size !== this.displayedIds.size
      || [...this.projections.keys()].some(id => !this.displayedIds.has(id))) {
      this.displayedIds = new Set(this.projections.keys())
      this.hiddenItems = graphHiddenItems(this.visibilityNodes,
        this.representationEdges, this.displayedIds, this.representatives)
      this.visibilityDirty = false
      this.cameraChanged = true
    }
    // Transparent quads share clip depth. Blend from back to front and use
    // the middle 80% of visible distances so a lone outlier cannot flatten the view.
    const layers = [...this.projections.values()].sort((a, b) => a.depth - b.depth)
    const trim = Math.floor(layers.length / 10)
    const front = -(layers[layers.length - 1 - trim]?.depth ?? -1)
    const back = -(layers[trim]?.depth ?? -1)
    const span = Math.max(back - front, front * 0.18)
    const focus = this.selected && this.displayById.has(this.selected)
    // Keep isolated endpoints legible, especially in small graphs.
    const haze = Math.min(1, Math.max(0.35, layers.length / 64))
    for (const projection of layers) {
      const { id, depth } = projection
      const distance = Math.min(1, Math.max(0, (-depth - front) / span))
      const neighbor = this.neighbors.has(id)
      const strength = id === this.selected ? 0 : neighbor ? 0.35 : haze
      projection.fog = distance * (2 - distance) * strength
      // Preserve perspective even when near markers hit the screen-size cap.
      // In sparse views keep the geometric scale stable as other nodes leave the frame.
      const base = Math.max(8, projection.size * (1 - 0.56 * projection.fog * haze))
      projection.compact = base < 12
      projection.size = graphHiddenDiameter(base, this.hiddenItems.mass.get(id) ?? 0) * (id === this.selected ? 1.12 : 1)
    }
    spaceGraphMarkers(layers, this.width, this.height, this.selected)
    for (const projection of layers) {
      const { id, x, y, size } = projection
      const marker = this.displayById.get(id)!
      const selected = id === this.selected
      const neighbor = this.neighbors.has(id)
      this.indexMarker(projection)
      centers?.setXY(count, x, y)
      const paint = this.markerPaint(marker)
      tints?.setXYZ(count, ...paint.fill)
      const shape = marker.symbol === 'circle' ? 0 : marker.symbol === 'diamond' ? 1 : marker.symbol === 'roundRect' ? 2 : 3
      const opacity = selected || neighbor ? 1 : focus ? 0.45 : 0.6 + 0.4 * marker.opacity
      const glyph = shape === 3 ? this.glyphs.get(marker.symbol) : null
      // Anchor links with a circle while the icon is loading.
      appearances?.setXYZW(count, size, shape === 3 && (!glyph || projection.compact || size < 12) ? 0 : shape,
        Math.max(0.2, opacity * (1 - 0.78 * projection.fog)), projection.fog)
      borders?.setXYZW(count, ...(selected ? paint.selectedBorder : paint.border))
      borderWidths?.setX(count, selected && marker.borderWidth > 0 ? 4 : marker.borderWidth)
      glyphs?.setXY(count, glyph?.index ?? 0, glyph?.colored ?? 0)
      count++
      represented += 1 + (this.proxyCells.has(marker.id) ? marker.grouped : 0)
    }
    this.paintLinks(omitted)
    this.paintOverlay()
    // Collapse only quads replaced by a visible image, including transparent previews.
    let index = 0
    for (const point of layers) {
      if (this.images.has(point.id)) appearances?.setX(index, 0)
      index++
    }
    // Each displayed node has at most one instance, either here or in the scene.
    for (const point of this.edgeMarkers.values()) {
      const paint = this.markerPaint(this.displayById.get(point.id)!)
      this.indexMarker(point)
      centers?.setXY(count, point.x, point.y)
      tints?.setXYZ(count, ...paint.fill)
      appearances?.setXYZW(count, point.size, 0, 1, 0)
      borders?.setXYZW(count, ...paint.border)
      borderWidths?.setX(count, point.id === this.selected ? 2 : 1)
      count++
    }
    this.geometry.instanceCount = count
    this.navigationDepth = Number.isFinite(closestDepth) ? Math.max(this.camera.near, closestDepth) : null
    for (const attribute of [centers, tints, appearances, borders, glyphs, borderWidths]) if (attribute) {
      attribute.clearUpdateRanges(); attribute.addUpdateRange(0, count * attribute.itemSize); attribute.needsUpdate = true
    }
    if (this.viewZoom <= 1.2) this.linkOverview = true
    else if (this.viewZoom >= 1.5) this.linkOverview = false
    this.linkMaterial.uniforms.detailed!.value = Number(!this.linkOverview)
    this.linkMaterial.uniforms.densityGain!.value = Math.max(this.linkOverview ? 0.45 : 0,
      Math.min(1, Math.sqrt(200 / Math.max(1, this.visibleLinks))))
    this.renderer.render(this.scene, this.camera)
    // Renderer evidence, available to the existing browser harness.
    this.host.dataset.graph3dNodes = String(this.projections.size)
    this.host.dataset.graph3dEdgeMarkers = String(this.edgeMarkers.size)
    this.host.dataset.graph3dLinks = String(this.visibleLinks)
    this.host.dataset.graph3dLinkSegments = String(this.linkGeometry.instanceCount * 4)
    this.host.dataset.graph3dDrawCalls = String(this.renderer.info.render.calls)
    this.host.dataset.graph3dZoom = String(this.navigationZoom)
    this.host.dataset.graph3dFrames = String(++this.paints)
    this.host.dataset.graph3dGrouped = String(this.spatialGrouped)
    this.host.dataset.graph3dRepresented = String(represented)
    this.host.dataset.graph3dSourceLinks = String(this.sourceLinks.length)
    this.host.dataset.graph3dCamera = JSON.stringify(this.view)
  }

  private markerPaint(marker: Graph3dMarker): MarkerPaint {
    const cached = this.markerPaints.get(marker)
    if (cached) return cached
    const border = (value: string): [number, number, number, number] => {
      const rgba = /^rgba\(([^)]+)\)$/.exec(value)?.[1]?.split(',')
      this.colors.set(rgba ? `rgb(${rgba.slice(0, 3).join(',')})` : value)
      return [this.colors.r, this.colors.g, this.colors.b, rgba ? Number(rgba[3]) : 1]
    }
    this.colors.set(marker.color)
    const paint: MarkerPaint = { fill: [this.colors.r, this.colors.g, this.colors.b],
      border: border(marker.borderColor), selectedBorder: border(marker.selectedBorderColor) }
    this.markerPaints.set(marker, paint)
    return paint
  }

  private markerTitle(marker: Graph3dMarker, compact = false): string {
    const count = this.hiddenItems.count.get(marker.id) ?? 0
    return count && !this.proxyCells.has(marker.id) ? this.hiddenTitle(marker.title, count, compact) : marker.title
  }

  private zoomMarkers(previous: LinkPaint[]): ReadonlySet<string> {
    if (previous === this.linkPaints) return this.displayedIds
    // When a group splits, keep one real relation per previously drawn line.
    // Its first member may already be outside the frame.
    const retained = new Set(this.displayedIds)
    const symbol = (id: string) => this.representatives.get(id) ?? id
    const visible = (id: string) => this.projections.has(symbol(id))
    for (const { edges, chunks } of previous) {
      if (!chunks) continue
      const edge = edges.find(e => visible(e.source) && visible(e.target))
        ?? edges.find(e => visible(e.source) || visible(e.target))
      if (!edge) continue
      retained.add(symbol(edge.source))
      retained.add(symbol(edge.target))
    }
    return retained
  }

  private updateFrontier(): void {
    if (!this.frontierDirty && !this.cameraChanged) return
    // Measure each region before culling. Keep at least the fitted map's
    // detail, including for distant groups and off-screen neighbors.
    const focal = this.height / (2 * Math.tan(this.camera.fov * Math.PI / 360))
    const retained = this.zoomingIn ? { ids: this.displayedIds, groups: this.representatives } : undefined
    const frontier = graphFrontier(this.regions, center => {
      const depth = Math.min(this.fitDistance, Math.abs(this.cameraZ(center)))
      return focal / Math.max(this.camera.near, depth)
    }, this.density, this.openedCells, this.selected, this.frontierDirty ? undefined : this.foldedCells, retained)
    const folded = new Set(frontier.filter(item => item.folded).map(item => item.region.key))
    if (!this.frontierDirty && folded.size === this.foldedCells.size && [...folded].every(key => this.foldedCells.has(key))) return
    this.frontierDirty = false
    this.cameraChanged = true
    this.foldedCells = folded
    this.displayById.clear()
    this.representatives = new Map(this.representation.representatives)
    this.representationEdges = this.representation.edges
    this.visibilityNodes = this.representation.nodes
    this.visibilityDirty = true
    this.proxyCells.clear()
    this.spatialGrouped = 0
    const representatives = new Map<string, string>()
    const virtualNodes: { id: string; virtual: true; population?: number }[] = []
    const individuals: Graph3dMarker[] = []
    const titles = new Map<number, string>()
    this.cells = frontier.map(({ region, folded }) => {
      const bounds = new Box3()
      const group = region.markers
      if (!folded) {
        for (const marker of group) {
          this.displayById.set(marker.id, marker)
          individuals.push(marker)
          bounds.expandByPoint(this.projected.set(marker.point.x, marker.point.y, marker.point.z))
        }
        return { bounds, displayed: group }
      }
      const id = `@cell:${region.key}`
      const point = { x: 0, y: 0, z: 0 }
      let size = 0
      for (const member of group) {
        representatives.set(member.id, id)
        bounds.expandByPoint(this.projected.set(member.point.x, member.point.y, member.point.z))
        point.x += member.point.x; point.y += member.point.y; point.z += member.point.z
        size += member.size
      }
      point.x /= group.length; point.y /= group.length; point.z /= group.length
      if (!titles.has(group.length)) titles.set(group.length, this.groupTitle(group.length))
      const marker = { ...group[0]!, id, point, title: titles.get(group.length)!, grouped: group.length - 1,
        priority: 30, size: size / group.length }
      virtualNodes.push({ id, virtual: true })
      this.displayById.set(id, marker)
      this.proxyCells.set(id, region.key)
      this.spatialGrouped += group.length - 1
      return { bounds, displayed: [marker], members: group }
    })
    this.rebuildLinks(representatives)
    if (virtualNodes.length) {
      // With no filters, folded semantic leaves or unloaded children, a region
      // can carry its members' weight directly. Traverse the reduced graph when
      // panning, instead of rebuilding thousands of identical one-hop routes.
      const compact = this.representation.nodes.length === this.markers.length
        && !this.representation.nodes.some(node => node.children_count)
      if (compact) {
        for (const node of virtualNodes) node.population = this.displayById.get(node.id)!.grouped + 1
        this.visibilityNodes = [...individuals, ...virtualNodes]
        // The paint list already has the exact projected endpoints, relation
        // kinds and suggestion flags needed to propagate hidden populations.
        this.representationEdges = this.linkPaints
        this.representatives = representatives
        return
      }
      this.visibilityNodes = [...this.representation.nodes, ...virtualNodes]
      for (const [member, group] of representatives) this.representatives.set(member, group)
      const representativeFor = (id: string): string => {
        const anchor = this.representation.representatives.get(id) ?? id
        return representatives.get(anchor) ?? anchor
      }
      const projected: MemoryGraphEdge[] = []
      const seen = new Set<string>()
      for (const edge of this.representation.edges) {
        if (edge.suggested) continue
        const source = representativeFor(edge.source_item_id), target = representativeFor(edge.target_item_id)
        if (source === target) continue
        if (source === edge.source_item_id && target === edge.target_item_id) continue
        const key = `${source}:${target}:${edge.relation_type === 'parent_of'}`
        if (seen.has(key)) continue
        seen.add(key)
        projected.push({ ...edge, source_item_id: source, target_item_id: target })
      }
      this.representationEdges = [...this.representation.edges, ...projected]
    }
  }

  private rebuildLinks(representatives: ReadonlyMap<string, string>): void {
    this.crowded = crowdedBranches(this.largeBranches, representatives)
    this.linkPaints = []
    this.linkBuffersDirty = true
    this.neighbors.clear()
    const focus = this.selected && this.displayById.has(this.selected) ? this.selected : null
    const pairs = new Map<string, Map<string, LinkPaint[]>>()
    const tints = new Map<string, number[]>()
    for (const edge of this.sourceLinks) {
      const source = representatives.get(edge.source) ?? edge.source
      const target = representatives.get(edge.target) ?? edge.target
      if (source === target || !this.displayById.has(source) || !this.displayById.has(target)) continue
      // Aggregate only equal type/direction/status. Internal links remain in
      // sourceLinks and reappear when their spatial cell unfolds.
      let targets = pairs.get(source)
      if (!targets) {
        targets = new Map()
        pairs.set(source, targets)
      }
      const parallel = targets.get(target)
      const prior = parallel?.find(link => link.relation_type === edge.type && link.suggested === edge.suggested)
      if (prior) {
        prior.edges.push(edge)
        continue
      }
      const active = source === focus || target === focus
      if (active) this.neighbors.add(source === focus ? target : source)
      const opacity = (value: number): number => active ? Math.max(value, 0.85) : focus ? value * 0.18 : value
      if (!tints.has(edge.color)) {
        this.colors.set(edge.color)
        tints.set(edge.color, [this.colors.r, this.colors.g, this.colors.b])
      }
      const paint: LinkPaint = { edges: [edge], source_item_id: source, target_item_id: target, relation_type: edge.type,
        suggested: edge.suggested, curvature: edge.curvature, chunks: 0,
        attributes: { endpoints: [0, 0, 0, 0], endpointFog: [0, 0],
          tint: tints.get(edge.color)!, suggestion: [Number(edge.suggested)], curvature: [edge.curvature],
          appearance: [edge.overviewStyle.width, edge.width, opacity(edge.overviewStyle.opacity), opacity(edge.opacity)] } }
      if (parallel) parallel.push(paint)
      else targets.set(target, [paint])
      this.linkPaints.push(paint)
    }
    for (const paint of this.linkPaints) if (paint.edges.length > 1) {
      const scale = Math.min(3, 1 + Math.log2(paint.edges.length) / 3)
      const style = paint.attributes.appearance!
      for (let i = 0; i < 2; i++) style[i] = style[i]! * scale
      for (let i = 2; i < 4; i++) style[i] = Math.min(1, style[i]! * scale)
    }
  }

  private indexMarker(point: Graph3dProjection): void {
    const key = `${Math.floor(point.x / 80)},${Math.floor(point.y / 80)}`
    if (!this.buckets.has(key)) this.buckets.set(key, [])
    this.buckets.get(key)!.push(point)
  }

  private edgeMarker(id: string): Graph3dProjection {
    const existing = this.edgeMarkers.get(id)
    if (existing) return existing
    const p = this.displayById.get(id)!.point
    // Camera-space bearings remain finite when crossing the camera plane.
    const relative = this.projected.set(p.x, p.y, p.z).applyMatrix4(this.camera.matrixWorldInverse)
    const dx = relative.x
    const dy = Math.hypot(dx, relative.y) < this.camera.near ? 1 : -relative.y
    const horizontal = Math.abs(dx) / Math.max(1, this.width / 2 - 9)
    const vertical = Math.abs(dy) / Math.max(1, this.height / 2 - 9)
    const scale = 1 / Math.max(horizontal, vertical)
    const point = { id, x: this.width / 2 + dx * scale, y: this.height / 2 + dy * scale,
      size: 10, depth: relative.z, near: false, fog: 0 }
    // Separate neighbors sharing a bearing without scanning the entire perimeter.
    const axis = horizontal > vertical ? 'y' : 'x'
    const side = axis === 'y' ? (dx < 0 ? 0 : 1) : (dy < 0 ? 2 : 3)
    const length = axis === 'y' ? this.height : this.width
    const middle = Math.round(length / 24)
    const slot = Math.round((point[axis] - length / 2) / 12)
    for (let step = 0; step < 13; step++) {
      const offset = slot + (step % 2 ? (step + 1) / 2 : -step / 2)
      const position = length / 2 + offset * 12
      const key = (middle + offset) * 4 + side
      if (position < 12 || position > length - 12 || this.edgeSlots.has(key)) continue
      this.edgeSlots.add(key)
      point[axis] = position
      break
    }
    this.edgeMarkers.set(id, point)
    return point
  }

  private paintLinks(omitted: ReadonlySet<string>): void {
    this.edgeMarkers.clear()
    this.edgeSlots.clear()
    let count = 0
    this.visibleLinks = 0
    for (const link of this.linkPaints) {
      const { source_item_id: from, target_item_id: to } = link
      let source = this.projections.get(from), target = this.projections.get(to)
      let chunks = 0
      if ((source || target) && !omitted.has(from) && !omitted.has(to)) {
        source ??= this.edgeMarker(from)
        target ??= this.edgeMarker(to)
        const ends = link.attributes.endpoints!
        const fog = link.attributes.endpointFog!
        fog[0] = source.fog; fog[1] = target.fog
        ends[0] = source.x; ends[1] = source.y; ends[2] = target.x; ends[3] = target.y
        const length = Math.hypot(target.x - source.x, target.y - source.y)
        // The quadratic's chord error is at most abs(bend) / (2 * segments^2).
        // Target 0.75 CSS px, with four-segment steps and hysteresis.
        const needed = Math.min(64, Math.max(4, Math.sqrt(Math.abs(link.curvature * length) / 1.5)))
        chunks = Math.ceil(needed / 4)
        if (chunks < link.chunks && needed > (link.chunks - 1) * 4 - 1) chunks = link.chunks
        count += chunks
        this.visibleLinks++
      }
      if (chunks !== link.chunks) { link.chunks = chunks; this.linkBuffersDirty = true }
    }
    if (!count) { this.linkGeometry.instanceCount = 0; return }
    if (count > this.linkCapacity) {
      // Reuse GPU buffers across regrouping; release the old allocation before
      // growing it, since replacing attributes alone does not free GPU memory.
      this.linkGeometry.dispose()
      this.linkCapacity = 2 ** Math.ceil(Math.log2(Math.max(16, count)))
      for (const [name, components] of [['endpoints', 4], ['endpointFog', 2], ['tint', 3], ['suggestion', 1], ['appearance', 4], ['curvature', 1], ['curveRange', 2]] as const) {
        this.linkGeometry.setAttribute(name, new InstancedBufferAttribute(new Float32Array(this.linkCapacity * components), components).setUsage(DynamicDrawUsage))
      }
    }
    for (const [name, attribute] of Object.entries(this.linkGeometry.attributes)) {
      if (name !== 'endpoints' && name !== 'endpointFog' && !this.linkBuffersDirty) continue
      if (!(attribute instanceof InstancedBufferAttribute)) continue
      let index = 0
      for (const link of this.linkPaints) {
        const values = link.attributes[name]
        for (let chunk = 0; chunk < link.chunks; chunk++) {
          if (name === 'curveRange') attribute.setXY(index, chunk / link.chunks, 1 / link.chunks)
          else attribute.array.set(values!, index * attribute.itemSize)
          index++
        }
      }
      attribute.clearUpdateRanges(); attribute.addUpdateRange(0, count * attribute.itemSize); attribute.needsUpdate = true
    }
    this.linkGeometry.instanceCount = count
    this.linkBuffersDirty = false
  }

  private activate(id: string): void {
    const cell = this.proxyCells.get(id)
    if (cell) {
      this.openedCells.add(cell)
      this.frontierDirty = true
      this.selected = null
      this.focus(id)
    } else this.onSelect(id)
  }

  private paintOverlay(): void {
    const aliveLabels = new Set<string>(), aliveImages = new Set<string>()
    const markers = [...this.projections.values()]
    const occupied = [...this.edgeMarkers.values()].map(({ x, y, size }) => ({ x, y, w: size, h: size }))
    const intersects = (x: number, y: number, w: number, h: number): boolean => occupied.some(rect =>
      Math.abs(rect.x - x) < (rect.w + w) / 2 + 4 && Math.abs(rect.y - y) < (rect.h + h) / 2 + 4)
    const representsHidden = (id: string): boolean => (this.hiddenItems.count.get(id) ?? 0) > 0
    let ordinaryLabels = 0
    const ordered = [...this.projections.values()].filter(point => {
      const marker = this.displayById.get(point.id)!
      return representsHidden(point.id) || point.near || this.previews.has(point.id) || marker.priority >= 8 || marker.grouped || point.id === this.selected
    }).sort((a, b) =>
      (a.id === this.selected ? -100 : -this.displayById.get(a.id)!.priority)
      - (b.id === this.selected ? -100 : -this.displayById.get(b.id)!.priority)
      || (this.projections.size > 24 ? b.depth - a.depth : 0))
    for (const point of ordered) {
      const marker = this.displayById.get(point.id)!
      const preview = this.previews.get(marker.id)
      if (preview && point.near) {
        const w = preview.aspect >= 1 ? point.size : point.size * preview.aspect
        const h = preview.aspect >= 1 ? point.size / preview.aspect : point.size
        if (!intersects(point.x, point.y, w, h)) {
          let img = this.images.get(marker.id)
          if (!img) {
            img = document.createElement('img'); img.alt = ''; img.draggable = false
            Object.assign(img.style, { position: 'absolute', transform: 'translate(-50%, -50%)', objectFit: 'contain' })
            this.images.set(marker.id, img); this.overlay.append(img)
          }
          if (img.getAttribute('src') !== preview.url) img.src = preview.url
          img.style.opacity = String(1 - 0.78 * point.fog)
          img.style.filter = point.fog ? `saturate(${1 - 0.55 * point.fog})` : ''
          Object.assign(img.style, { left: `${point.x}px`, top: `${point.y}px`, width: `${w}px`, height: `${h}px` })
          occupied.push({ x: point.x, y: point.y, w, h }); aliveImages.add(marker.id)
        }
      }
      const alwaysLabel = point.id === this.selected || representsHidden(point.id) && this.projections.size <= 24
        || marker.priority >= 40 && !this.proxyCells.has(marker.id)
      if (!alwaysLabel && point.fog > 0.75 && marker.priority < 10 && !representsHidden(point.id)) continue
      if (!alwaysLabel && aliveLabels.size >= Math.min(80, Math.max(12, this.width * this.height / 15000))) continue
      if (!alwaysLabel && !representsHidden(point.id) && ordinaryLabels >= (this.viewZoom < 1.8 ? 12 : 60)) continue
      if (!alwaysLabel && !point.near && marker.priority < 8 && !marker.grouped && marker.id !== this.selected) continue
      const badge = this.proxyCells.has(marker.id) && marker.symbol === 'circle' && point.size >= 32
      const title = badge ? String(marker.grouped + 1) : marker.title
      const w = Math.min(180, this.width - 8, title.length * 7 + 8), h = 20
      let x = Math.max(w / 2 + 4, Math.min(this.width - w / 2 - 4, point.x))
      const offset = point.size / 2 + h / 2 + 4
      const desiredY = badge ? point.y : point.y + offset + h / 2 <= this.height ? point.y + offset : point.y - offset
      let y = alwaysLabel ? Math.max(h / 2, Math.min(this.height - h / 2, desiredY)) : desiredY
      const free = (cx: number, cy: number) => cx >= w / 2 && cx <= this.width - w / 2
        && cy >= h / 2 && cy <= this.height - h / 2 && !intersects(cx, cy, w, h)
        && !markers.some(other => other !== point
          && Math.abs(other.x - cx) < (other.size + w) / 2 + 3
          && Math.abs(other.y - cy) < (other.size + h) / 2 + 3)
      if (!free(x, y)) {
        const side = (point.size + w) / 2 + 5
        const candidates: [number, number][] = [
          [x, point.y - offset], [point.x + side, point.y], [point.x - side, point.y],
          [point.x + side, point.y + offset], [point.x - side, point.y + offset],
          [point.x + side, point.y - offset], [point.x - side, point.y - offset],
        ]
        if (alwaysLabel) for (const extra of [h, 2 * h, 3 * h]) {
          candidates.push([x, point.y + offset + extra], [x, point.y - offset - extra],
            [point.x + side + extra, point.y], [point.x - side - extra, point.y])
        }
        const alternative = !badge && candidates.find(([cx, cy]) => free(cx, cy))
        if (alternative) { x = alternative[0]; y = alternative[1] }
        else if (!alwaysLabel) continue
      }
      let label = this.elements.get(marker.id)
      if (!label) {
        label = document.createElement('div')
        Object.assign(label.style, { position: 'absolute', transform: 'translate(-50%, -50%)', font: '12px sans-serif',
          whiteSpace: 'nowrap', textOverflow: 'ellipsis', overflow: 'hidden', borderRadius: '3px', padding: '2px 4px' })
        this.elements.set(marker.id, label); this.overlay.append(label)
      }
      label.textContent = title
      label.style.opacity = String(1 - 0.42 * point.fog)
      label.setAttribute('aria-label', marker.title)
      label.style.fontWeight = badge ? '700' : ''
      label.style.background = badge ? 'rgba(255,255,255,0.93)' : ''
      label.dataset.nodeId = marker.id
      label.dataset.nodeX = String(point.x)
      label.dataset.nodeY = String(point.y)
      label.title = this.markerTitle(marker)
      Object.assign(label.style, { left: `${x}px`, top: `${y}px`, maxWidth: `${w}px`, color: badge ? marker.borderColor : this.ink })
      occupied.push({ x, y, w, h }); aliveLabels.add(marker.id)
      if (!alwaysLabel) ordinaryLabels++
    }
    for (const [id, label] of this.elements) if (!aliveLabels.has(id)) { label.remove(); this.elements.delete(id) }
    for (const [id, img] of this.images) if (!aliveImages.has(id)) { img.remove(); this.images.delete(id) }
  }

  private pointerDown = (event: PointerEvent): void => {
    if (this.disposed || this.suspended) return
    this.host.focus({ preventScroll: true })
    this.updatePanSpeed(event.clientX, event.clientY)
    if (event.pointerType === 'touch') this.touchPointers.set(event.pointerId, { x: event.clientX, y: event.clientY })
    if (this.pointer) { this.pointer.moved = true; return }
    if (!event.isPrimary || event.button !== 0) return
    const nodeId = this.pick(event.clientX, event.clientY)
    const marker = nodeId && !this.edgeMarkers.has(nodeId) ? this.displayById.get(nodeId) : null
    const pivot = marker ? new Vector3(marker.point.x, marker.point.y, marker.point.z) : this.controls.target.clone()
    // The capture listener chooses the native gesture before OrbitControls
    // handles this press. Keep that choice until release, independent of hover.
    if (event.pointerType === 'mouse') {
      this.controls.mouseButtons.LEFT = nodeId || event.ctrlKey || event.metaKey || event.shiftKey ? MOUSE.ROTATE : MOUSE.PAN
    }
    this.pointer = { pointerId: event.pointerId, x: event.clientX, y: event.clientY, lastX: event.clientX, lastY: event.clientY,
      nodeId, moved: false, orbit: marker && event.pointerType === 'mouse' && !event.ctrlKey && !event.metaKey && !event.shiftKey
        ? this.orbitGesture(pivot, event.clientX, event.clientY) : null }
  }
  private updatePanSpeed(clientX: number, clientY: number): void {
    const rect = this.host.getBoundingClientRect()
    const x = clientX - rect.left, y = clientY - rect.top
    let nearest: Graph3dProjection | null = null, distance = Infinity
    for (const point of this.projections.values()) {
      const squared = (point.x - x) ** 2 + (point.y - y) ** 2
      if (squared < distance) { nearest = point; distance = squared }
    }
    // Keep the selected visible node on the navigation plane. Choosing another
    // depth from an empty corner makes that node slide faster or slower than
    // the pointer, even though the camera-target distance is unchanged.
    const plane = (this.selected ? this.projections.get(this.selected) : null) ?? nearest
    const marker = plane ? this.displayById.get(plane.id) : null
    if (!marker) return // Keep the last usable scale when navigating empty space.
    const offset = this.controls.target.clone().sub(this.camera.position)
    const targetDistance = offset.length()
    if (targetDistance <= this.camera.near) return
    const depth = new Vector3(marker.point.x, marker.point.y, marker.point.z)
      .sub(this.camera.position).dot(offset.divideScalar(targetDistance))
    // Fly-through zoom preserves the camera-target distance. Native panning
    // must instead follow the local visible plane, fixed until this drag ends.
    this.controls.panSpeed = Math.max(this.camera.near, depth) / targetDistance
  }
  private pointerMove = (event: PointerEvent): void => {
    if (event.pointerType === 'touch' && this.touchPointers.has(event.pointerId)) {
      const previous = this.pinchDistance()
      this.touchPointers.set(event.pointerId, { x: event.clientX, y: event.clientY })
      const next = this.pinchDistance()
      if (previous > 0 && next > 0) this.zoomBy(next / previous)
    }
    const pointer = this.pointer
    if (!pointer && event.pointerType === 'mouse') {
      const id = this.pick(event.clientX, event.clientY)
      this.renderer.domElement.title = id ? this.markerTitle(this.displayById.get(id)!) : ''
    }
    if (!pointer || pointer.pointerId !== event.pointerId) return
    pointer.lastX = event.clientX; pointer.lastY = event.clientY
    const threshold = event.pointerType === 'touch' ? 5 : 0
    if (Math.hypot(event.clientX - pointer.x, event.clientY - pointer.y) > threshold) pointer.moved = true
    // A deliberate left drag leaves the centered overview before native panning
    // updates the camera; otherwise the change handler would undo its movement.
    if (event.pointerType === 'mouse' && pointer.moved && (event.buttons & 1)) this.overview = false
    if (pointer.orbit && pointer.moved && (event.buttons & 1)) {
      // Orbit the camera and its viewing target as one rigid frame around the
      // picked pivot. The pivot is not the viewing target: its screen position
      // stays unchanged, including at the first pixel of the gesture.
      event.preventDefault(); event.stopImmediatePropagation()
      this.overview = false
      const gesture = pointer.orbit, speed = 2 * Math.PI * this.controls.rotateSpeed / this.height
      const yaw = new Quaternion().setFromAxisAngle(this.camera.up, -(event.clientX - gesture.x) * speed)
      const phi = Math.max(0.000001, Math.min(Math.PI - 0.000001, gesture.phi - (event.clientY - gesture.y) * speed))
      const rotation = new Quaternion().setFromAxisAngle(gesture.right.clone().applyQuaternion(yaw), phi - gesture.phi).multiply(yaw)
      this.camera.position.copy(gesture.position).sub(gesture.pivot).applyQuaternion(rotation).add(gesture.pivot)
      this.controls.target.copy(gesture.target).sub(gesture.pivot).applyQuaternion(rotation).add(gesture.pivot)
      this.controls.update()
      this.schedule()
    }
  }
  private orbitGesture(pivot: Vector3, x: number, y: number): OrbitGesture {
    const direction = this.camera.position.clone().sub(this.controls.target).normalize()
    return { x, y, pivot, position: this.camera.position.clone(), target: this.controls.target.clone(),
      right: new Vector3(1, 0, 0).applyQuaternion(this.camera.quaternion),
      phi: Math.acos(Math.max(-1, Math.min(1, direction.dot(this.camera.up)))) }
  }
  private pinchDistance(): number {
    if (this.touchPointers.size !== 2) return 0
    const [first, second] = [...this.touchPointers.values()]
    return Math.hypot(first!.x - second!.x, first!.y - second!.y)
  }
  private pointerUp = (event: PointerEvent): void => {
    this.touchPointers.delete(event.pointerId)
    const pointer = this.pointer
    if (!pointer || pointer.pointerId !== event.pointerId) return
    this.pointer = null
    const threshold = event.pointerType === 'touch' ? 5 : 0
    if (pointer.moved || event.button !== 0 || Math.hypot(event.clientX - pointer.x, event.clientY - pointer.y) > threshold) return
    if (pointer.nodeId && this.pick(event.clientX, event.clientY) === pointer.nodeId) this.activate(pointer.nodeId)
  }
  private pointerCancel = (event: PointerEvent): void => {
    this.touchPointers.delete(event.pointerId)
    if (this.pointer?.pointerId === event.pointerId) this.pointer = null
  }
  private wheel = (event: WheelEvent): void => {
    if (this.disposed || this.suspended || event.deltaY === 0) return
    if (this.pointer) this.pointer.moved = true
    event.preventDefault(); event.stopImmediatePropagation()
    const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? this.height : 1
    this.zoomBy(2 ** Math.max(-1, Math.min(1, -event.deltaY * unit * 0.0016)), { x: event.clientX, y: event.clientY })
    this.updatePanSpeed(event.clientX, event.clientY)
    if (this.pointer?.orbit) this.pointer.orbit = this.orbitGesture(this.pointer.orbit.pivot, this.pointer.lastX, this.pointer.lastY)
  }
  private pick(clientX: number, clientY: number): string | null {
    const rect = this.host.getBoundingClientRect(), x = clientX - rect.left, y = clientY - rect.top
    let nearest: Graph3dProjection | null = null, distance = Infinity
    for (let bx = Math.floor((x - 160) / 80); bx <= Math.floor((x + 160) / 80); bx++) {
      for (let by = Math.floor((y - 160) / 80); by <= Math.floor((y + 160) / 80); by++) {
        for (const point of this.buckets.get(`${bx},${by}`) ?? []) {
          const d = Math.hypot(point.x - x, point.y - y)
          const hit = this.images.has(point.id)
            ? Math.max(Math.abs(x - point.x), Math.abs(y - point.y)) <= Math.max(8, point.size / 2)
            : d <= Math.max(8, point.size / 2)
          if (hit && (d < distance || d === distance && point.depth > (nearest?.depth ?? -Infinity))) {
            nearest = point; distance = d
          }
        }
      }
    }
    return nearest?.id ?? null
  }
  private keydown = (event: KeyboardEvent): void => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.defaultPrevented) return
    if (event.key === 'Home') { event.preventDefault(); this.fit() }
    else if (event.key === '+' || event.key === '=') { event.preventDefault(); this.zoomBy(1.25) }
    else if (event.key === '-' || event.key === '_') { event.preventDefault(); this.zoomBy(0.8) }
    else if (event.key === 'Enter') {
      const id = this.selected ?? this.projections.keys().next().value
      if (id) { event.preventDefault(); this.activate(id) }
    } else if (event.key.startsWith('Arrow')) {
      event.preventDefault()
      const ids = [...this.projections.keys(), ...this.edgeMarkers.keys()]
      if (!ids.length) return
      const index = this.selected ? ids.indexOf(this.selected) : -1
      const step = event.key === 'ArrowLeft' || event.key === 'ArrowUp' ? -1 : 1
      const start = index < 0 && step < 0 ? 0 : index
      this.selected = ids[(start + step + ids.length) % ids.length]!
      this.frontierDirty = true
      const marker = this.displayById.get(this.selected)
      this.host.setAttribute('aria-description', marker ? this.markerTitle(marker) : '')
      this.schedule()
    }
  }
  private contextLost = (event: Event): void => { event.preventDefault(); this.onFailure() }
  dispose(): void {
    if (this.disposed) return
    this.disposed = true
    if (this.frame !== null) cancelAnimationFrame(this.frame)
    this.controls.removeEventListener('change', this.changed)
    this.controls.dispose()
    this.renderer.domElement.removeEventListener('pointerdown', this.pointerDown, true)
    this.renderer.domElement.removeEventListener('pointermove', this.pointerMove, true)
    this.renderer.domElement.removeEventListener('pointerup', this.pointerUp, true)
    this.renderer.domElement.removeEventListener('pointercancel', this.pointerCancel, true)
    this.renderer.domElement.removeEventListener('lostpointercapture', this.pointerCancel, true)
    this.renderer.domElement.removeEventListener('wheel', this.wheel, true)
    this.renderer.domElement.removeEventListener('webglcontextlost', this.contextLost)
    this.host.removeEventListener('keydown', this.keydown)
    this.geometry.dispose(); this.material.dispose(); this.linkGeometry.dispose(); this.linkMaterial.dispose(); this.glyphs.dispose()
    this.renderer.dispose(); this.renderer.forceContextLoss()
    this.renderer.domElement.remove(); this.overlay.remove()
    this.markers = []; this.byId.clear(); this.projections.clear(); this.buckets.clear(); this.previews.clear()
    this.cells = []; this.fitPoints = []
    this.regions = []
    this.displayById.clear(); this.proxyCells.clear(); this.openedCells.clear(); this.foldedCells.clear(); this.sourceLinks = []; this.linkPaints = []
    this.elements.clear(); this.images.clear()
    this.edgeMarkers.clear()
    this.largeBranches = []; this.crowded.clear()
    this.representationEdges = []; this.visibilityNodes = []
    this.pointer = null; this.touchPointers.clear()
    this.onCamera = () => undefined
  }
}
