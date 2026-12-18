import { test } from 'node:test'
import assert from 'node:assert/strict'
import { graphPage, serverLayout } from './graphGeometry.ts'
import { graphRegions, graphFrontier } from './graphRegions.ts'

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

test('every scale covers each item once and keeps shares, kinds and the selected item distinct', () => {
  const nodes = ['alpha://', 'beta://', null].flatMap((resource_uri, i) =>
    Array.from({ length: 256 }, (_, j) => ({ id: `${i}-${j}`, entity_kind: resource_uri ? 'directory' : 'memory',
      resource_uri, point: { x: j % 16, y: Math.floor(j / 16), z: j % 3 } })))
  const roots = graphRegions(nodes, nodes)
  const selected = nodes[17].id
  for (const density of ['auto', 'dense', 'sparse']) {
    let count = 0
    for (const scale of [1, 25, 1000]) {
      const frontier = graphFrontier(roots, scale, density, new Set(), selected)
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
