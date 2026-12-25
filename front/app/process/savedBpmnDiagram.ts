import type { BpmnGraph, DiagramPoint, NodeKind } from './services/nativeProcessService'

const model = 'http://www.omg.org/spec/BPMN/20100524/MODEL'
const diagram = 'http://www.omg.org/spec/BPMN/20100524/DI'
const dc = 'http://www.omg.org/spec/DD/20100524/DC'
const di = 'http://www.omg.org/spec/DD/20100524/DI'

const kinds = new Map<string, NodeKind>([
  ['startEvent', 'start'], ['endEvent', 'end'], ['task', 'task'], ['userTask', 'human_task'],
  ['serviceTask', 'tool_call'], ['scriptTask', 'program'], ['callActivity', 'call'], ['subProcess', 'subprocess'],
  ['exclusiveGateway', 'if'], ['parallelGateway', 'parallel'], ['inclusiveGateway', 'inclusive'],
  ['complexGateway', 'complex'], ['eventBasedGateway', 'event_choice'], ['intermediateThrowEvent', 'event_none'],
  ['intermediateCatchEvent', 'event_wait'], ['sendTask', 'send_task'], ['receiveTask', 'receive_task'],
])

function children(parent: Element, ns: string, name: string): Element[] {
  return Array.from(parent.children).filter(child => child.namespaceURI === ns && child.localName === name)
}

function coordinate(element: Element, name: string): number | undefined {
  const value = element.getAttribute(name)?.trim()
  return value && Math.abs(Number(value)) <= 1_000_000 ? Number(value) : undefined
}

function point(element: Element): DiagramPoint | null {
  const x = coordinate(element, 'x'), y = coordinate(element, 'y')
  return x === undefined || y === undefined ? null : { x, y }
}

// Only for the read-only canvas. Never import XML nodes, executable settings or
// extension data into the editor draft when the server cannot compile a model.
export function savedBpmnDiagram(xml: string): BpmnGraph | null {
  if (!xml || xml.length > 2_000_000 || /<!\s*(DOCTYPE|ENTITY)/i.test(xml)) return null
  const root = new DOMParser().parseFromString(xml, 'application/xml').documentElement
  if (root.namespaceURI !== model || root.localName !== 'definitions' || root.querySelector('parsererror')) return null
  const processes = children(root, model, 'process')
  const selected = root.getAttributeNS('https://galaris.ai/bpmn/v1', 'processRef')
  const candidates = selected ? processes.filter(item => item.id === selected) : processes
  const [process] = candidates
  if (candidates.length !== 1 || !process?.id) return null

  const planes = children(root, diagram, 'BPMNDiagram').flatMap(item => children(item, diagram, 'BPMNPlane'))
    .filter(item => item.getAttribute('bpmnElement') === process.id)
  const [plane] = planes
  if (planes.length !== 1 || !plane) return null
  const shapes = new Map<string, Element>()
  for (const shape of children(plane, diagram, 'BPMNShape')) {
    const id = shape.getAttribute('bpmnElement')
    const [bounds] = children(shape, dc, 'Bounds')
    if (!id || !bounds || shapes.has(id)) return null
    shapes.set(id, bounds)
  }
  const graph: BpmnGraph = { schema_version: 'galaris.bpmn/v2', nodes: [], flows: [] }
  const ids = new Set<string>()
  const edges = new Map<string, Element>()
  for (const edge of children(plane, diagram, 'BPMNEdge')) {
    const id = edge.getAttribute('bpmnElement')
    if (!id || edges.has(id)) return null
    edges.set(id, edge)
  }
  for (const item of process.children) {
    if (item.namespaceURI !== model || ['documentation', 'extensionElements', 'laneSet', 'dataObject'].includes(item.localName)) continue
    const id = item.id
    if (!id || ids.has(id) || id.length > 255 || id in Object.prototype) return null
    ids.add(id)
    if (item.localName === 'sequenceFlow') {
      const source = item.getAttribute('sourceRef'), target = item.getAttribute('targetRef')
      if (!source || !target || graph.flows.length >= 2048) return null
      const condition = children(item, model, 'conditionExpression')[0]?.textContent?.trim() || null
      const edge = edges.get(id)
      const waypoints = edge ? children(edge, di, 'waypoint').map(point) : []
      if (!waypoints.every(p => p !== null)) return null
      graph.flows.push({ id, source, target, condition, waypoints: waypoints.length >= 2 ? waypoints : undefined })
      continue
    }
    const kind = kinds.get(item.localName), bounds = shapes.get(id)
    const position = bounds && point(bounds)
    if (!kind || !position || !bounds || graph.nodes.length >= 1024) return null
    const width = coordinate(bounds, 'width')
    graph.nodes.push({ id, kind, title: item.getAttribute('name') || id, config: {}, body: null,
      ...position, diagram_width: width && width > 0 ? width : undefined })
  }
  const nodes = new Set(graph.nodes.map(node => node.id))
  if (!nodes.size || graph.flows.some(flow => !nodes.has(flow.source) || !nodes.has(flow.target))) return null
  return graph
}
