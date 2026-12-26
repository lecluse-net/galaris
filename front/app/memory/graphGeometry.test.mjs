import { test } from 'node:test'
import assert from 'node:assert/strict'
import { graphPage, serverLayout } from './graphGeometry.ts'
import { crowdedBranches, crowdedChildren, graphRegions, graphFrontier, omittedSiblings, siblingRatio, spaceGraphMarkers } from './graphRegions.ts'

const branchesFor = links => crowdedBranches(crowdedChildren(links), new Map())

test('geometry preserves page-crossing directed links, suggestion status and world coordinates', () => {
  const page = graphPage({ nodes: [{ id: 'a' }, { id: 'b' }], xyz: [[4, 7, 42], [5, -12, -8]],
    links: [['first', 0, 1, 'parent_of', 1, false], ['second', 'off-page', 0, 'related_to', 0.6, true]] })
  assert.deepEqual(page.edges, [
    { id: 'first', source_item_id: 'a', target_item_id: 'b', relation_type: 'parent_of', confidence: 1, suggested: false },
    { id: 'second', source_item_id: 'off-page', target_item_id: 'a', relation_type: 'related_to', confidence: 0.6, suggested: true },
  ])
  assert.deepEqual(serverLayout(page.nodes, 1).points, [['a', { x: 4, y: -7, z: 42 }], ['b', { x: 5, y: 12, z: -8 }]])
  assert.equal(serverLayout([...page.nodes, { id: 'legacy' }], 2), null)
})

test('branch sampling decreases smoothly without reducing the number shown as a branch grows', () => {
  const links = Array.from({ length: 10_020 }, (_, i) => ({ source: 'root', target: String(i) }))
  assert.equal(branchesFor(links.slice(0, 100)).size, 0)
  assert.equal(siblingRatio(100), 1)
  for (let count = 101; count <= 10_000; count++) {
    const previous = siblingRatio(count - 1)
    const ratio = siblingRatio(count)
    assert(ratio < previous)
    assert(count * ratio >= (count - 1) * previous)
  }
  assert.equal(siblingRatio(10_000), 0.05)
  const children = crowdedChildren(links)
  assert.equal(crowdedBranches(children, new Map()).get('root').budget, 501)
  const grouped = new Map(links.map(({ target }, i) => [target, `group-${i % 10}`]))
  assert.equal(crowdedBranches(children, grouped).size, 0)
})

test('merging two parents into a group never changes their children when zooming back in', () => {
  const links = ['a', 'b'].flatMap(source => Array.from({ length: 120 }, (_, i) => ({ source, target: source + i })))
  const children = crowdedChildren(links)
  const initial = crowdedBranches(children, new Map())
  const merged = crowdedBranches(children, new Map([['a', 'group'], ['b', 'group']]))
  assert.equal(merged.get('group').ids.length, 240)
  assert.deepEqual(crowdedBranches(children, new Map()), initial)
})

test('crowded branches reveal stable subsets at their own depth and preserve the selected child', () => {
  const children = Array.from({ length: 600 }, (_, i) => `child-${i}`)
  const links = children.map(target => ({ source: 'root', target }))
  const branches = branchesFor([...links, ...links].reverse())
  assert.deepEqual(branches, branchesFor(links))
  const markers = new Map(children.map(id => [id, { grouped: 0, hiddenMass: 0 }]))
  const points = new Map(children.map((id, i) => [id, {
    id, x: (i % 30) * 64, y: Math.floor(i / 30) * 64, size: 20, depth: -100,
  }]))
  markers.set('unrelated', { grouped: 0, hiddenMass: 0 })
  points.set('unrelated', { id: 'unrelated', x: -100, y: 0, size: 20, depth: -0.01 })
  const hidden = (zoom, selected = null) => omittedSiblings(branches, points, markers, selected, 100 * zoom, 'auto')
  const initial = hidden(1)
  let previous = initial
  assert.equal(previous.size, 500)
  const selected = [...previous][0]
  assert(!hidden(1, selected).has(selected))
  assert(!previous.has('unrelated'))
  for (const zoom of [1.1, 1.5, 2, 4]) {
    const current = hidden(zoom)
    assert(current.size < previous.size)
    assert(current.size > children.length / 2)
    assert([...current].every(id => previous.has(id)))
    previous = current
  }
  assert.deepEqual(hidden(1), initial)
  // Only 600 of 12,000 siblings are in frame. A full-branch budget of
  // 600 used to expose the entire slice even at the lowest zoom.
  const large = branchesFor([...links, ...Array.from({ length: 11_400 }, (_, i) =>
    ({ source: 'root', target: `outside-${i}` }))])
  const shown = zoom => {
    const omitted = omittedSiblings(large, points, markers, null, 100 * zoom, 'auto')
    return children.filter(id => !omitted.has(id)).length
  }
  assert.equal(shown(1), 30)
  assert(shown(4) > shown(1))
  assert(shown(40) < 150)
})

test('a slight orbit or pan keeps the same visible nodes across cell and depth boundaries', () => {
  const ids = Array.from({ length: 600 }, (_, i) => String(i))
  const markers = new Map(ids.map(id => [id, { grouped: 0, hiddenMass: 0, priority: 0 }]))
  for (const links of [[], ids.map(target => ({ source: 'root', target }))]) {
    const branches = branchesFor(links)
    const frame = (shift, previous) => {
      const points = new Map(ids.map((id, i) => [id, {
        id, x: (i % 30) * 41 + 5 + shift, y: Math.floor(i / 30) * 41,
        depth: -100 + (i % 2) * (shift - 0.5), size: 24,
      }]))
      const omitted = omittedSiblings(branches, points, markers, null, 100, 'auto', previous)
      return new Set(ids.filter(id => !omitted.has(id)))
    }
    const initial = frame(0)
    assert(initial.size > 0 && initial.size < ids.length)
    const moved = frame(1, initial)
    assert.deepEqual(moved, initial)
    assert.deepEqual(frame(0, moved), initial)
  }
})

test('one additional node entering the frame does not suddenly thin every small branch', () => {
  const points = new Map(Array.from({ length: 100 }, (_, i) => [String(i), {
    id: String(i), x: i % 10 * 32, y: Math.floor(i / 10) * 32, size: 24, depth: -100,
  }]))
  const markers = new Map([...points.keys(), 'extra'].map(id => [id, { grouped: 0, hiddenMass: 0, priority: 0 }]))
  const previous = new Set(points.keys())
  points.set('extra', { id: 'extra', x: 400, y: 0, size: 24, depth: -100 })
  const omitted = omittedSiblings(new Map(), points, markers, null, 100, 'auto', previous)
  assert.equal(omitted.size, 0)
})

test('a growing parent badge cannot erase every visible connection to a crowded branch', () => {
  const children = Array.from({ length: 120 }, (_, i) => `child-${i}`)
  const branches = branchesFor(children.map(target => ({ source: 'root', target })))
  const markers = new Map(['root', ...children].map(id => [id, { grouped: 0, hiddenMass: 0, priority: 0 }]))
  const visible = (size, offset, previous) => {
    const points = new Map(children.map((id, i) => [id, {
      id, x: (i % 2 ? 1 : -1) * offset, y: (i % 4 < 2 ? 1 : -1) * offset, size: 12, depth: -1000,
    }]))
    points.set('root', { id: 'root', x: 0, y: 0, size, depth: -500 })
    const omitted = omittedSiblings(branches, points, markers, null, 800, 'auto', previous)
    return new Set([...points.keys()].filter(id => !omitted.has(id)))
  }
  const initial = visible(12, 50)
  assert.equal(initial.size, 5)
  // The parent grows faster than the projected distances to its children.
  assert.deepEqual(visible(40, 74, initial), initial)
  // Restoring a camera into a tightly packed branch has no previous sample.
  const restored = visible(40, 8)
  assert(restored.has('root') && restored.size > 1)
  assert.deepEqual(visible(40, 8, restored), restored)
})

test('overlapping small branches share screen space and separate again on zoom', () => {
  const ids = Array.from({ length: 160 }, (_, i) => String(i))
  const branches = branchesFor(ids.map((target, i) => ({ source: i < 80 ? 'a' : 'b', target })))
  const markers = new Map(ids.map(id => [id, { grouped: 0, hiddenMass: 0, priority: 0 }]))
  const points = new Map(ids.map((id, i) => [id, {
    id, x: (i % 80) * 80, y: i < 80 ? 0 : 4, size: 24, depth: i < 80 ? -100 : -200,
  }]))
  const hidden = () => omittedSiblings(branches, points, markers, '80', 100, 'auto')
  const initial = hidden()
  assert.equal(initial.size, 80)
  assert(initial.has('0') && !initial.has('80'))
  assert(initial.has('81') && !initial.has('1'))
  for (const point of points.values()) point.y *= 20
  assert.equal(hidden().size, 0)
})

test('enlarged groups and coincident nodes leave room for their links without moving the selection', () => {
  const points = [0, 0, 28, 54, 130].map((dx, i) => ({ id: String(i), x: 200 + dx, y: 120, size: 96 }))
  spaceGraphMarkers(points, 640, 480, '1')
  assert.deepEqual([points[1].x, points[1].y], [200, 120])
  for (const [i, a] of points.entries()) {
    assert(a.size > 0)
    for (const b of points.slice(i + 1)) {
      assert(Math.max(Math.abs(a.x - b.x), Math.abs(a.y - b.y)) > (a.size + b.size) / 2)
    }
  }
})

test('equally wide groups open at their own depth and tolerate a small retreat', () => {
  const nodes = ['near', 'far'].flatMap((share, layer) => Array.from({ length: 36 }, (_, i) => ({
    id: `${share}-${i}`, entity_kind: 'directory', resource_scheme: share,
    point: { x: (i % 6) * 30, y: Math.floor(i / 6) * 30, z: layer ? -300 : -100 },
  })))
  const roots = graphRegions(nodes, nodes)
  const view = (cameraZ, previous) => graphFrontier(roots, center => 100 / (cameraZ - center.z),
    'auto', new Set(), null, previous)
  const folded = frame => new Set(frame.filter(item => item.folded).map(item => item.region.key))
  const first = folded(view(0))
  assert(!first.has(roots[0].key) && first.has(roots[1].key))
  assert.deepEqual(folded(view(5, first)), first)
  assert(folded(view(30, first)).has(roots[0].key))
})

test('every scale covers each item once and keeps shares, kinds and the selected item distinct', () => {
  const nodes = ['alpha://', 'beta://', null].flatMap((resource_uri, i) =>
    Array.from({ length: 256 }, (_, j) => ({ id: `${i}-${j}`, entity_kind: resource_uri ? 'directory' : 'memory',
      resource_uri, point: { x: j % 16, y: Math.floor(j / 16), z: j % 3 } })))
  const roots = graphRegions(nodes, nodes)
  const selected = nodes[17].id
  for (const density of ['auto', 'dense', 'sparse']) {
    let count = 0
    for (const scale of [1, 25, 1000]) {
      const frontier = graphFrontier(roots, () => scale, density, new Set(), selected)
      assert.deepEqual(frontier.flatMap(({ region }) => region.markers.map(m => m.id)).sort(), nodes.map(n => n.id).sort())
      for (const { region, folded } of frontier) if (folded) {
        assert.equal(new Set(region.markers.map(m => m.resource_uri)).size, 1)
        assert(!region.markers.some(m => m.id === selected))
      }
      const symbols = frontier.reduce((sum, item) => sum + (item.folded ? 1 : item.region.markers.length), 0)
      assert(symbols >= count)
      count = symbols
    }
    assert.equal(count, nodes.length)
  }
})
