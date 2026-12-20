# 0344 — Persistent geometry for private memory graphs

Accepted 2026-12-18. Extends 0165 and 0168.

The existing roots and expansion endpoints accept `geometry_3d`. After authorizing
the agent, the server resolves the page in its private user, agent and
search context. Legacy requests still return XY pairs. Geometry responses align
`xyz` with `nodes` and encode links as ID, source, target, type, confidence and
suggestion flag. Endpoints are zero-based indices when local to the page and UUIDs otherwise.

One SQL statement reads memory nodes, their relationships, counts and cached geometry.
For 3D roots, the browser requests up to 4,000 nodes via `geometry_limit` to avoid
repeating the graph selection for each group of 500. On edge overflow the server
retries the same cursor at the ordinary limit before computing geometry. Older
servers and child expansion keep the 500-node limit. Large layouts bound the number
of relaxation steps by the number of regions. The query resolves deferred children in bulk.
Directory markers carry
only the service scheme and root flag for grouping. Graph state uses the same
local scope, including document sharing and ownership. A position never grants access.

The graph represents the last indexed state. Geometry reads use the local projection.
Nearby visible nodes reuse authorized thumbnails. Missing previews are generated
through the detail services, which may contact the provider. Each preview appears
independently when ready. A remote rename, deletion or permission change can lag
in the graph until the projection changes. Opening a resource still uses its own
access policy.

DbAdmin adds nullable depth and layout version to the existing positions. A cold read
retains lateral anchors, places new regions and computes depth on a blocking worker
while holding the private view lock. The transaction writes only missing or stale points.
This serializes concurrent initialization and reset without consuming preference revisions.
The first read pays for placement. A warm read skips the solver. No acquisition
or background task impersonates a viewer. The browser worker remains available for
legacy responses. Filters reframe the stored geometry.

The client partitions dense layers by kind and directory share. Zoom and density
select a disjoint spatial cover. Aggregation retains the underlying directed links.
Dense overviews limit overlapping captions, while selection and hover expose names.
Positions, source rights and business relationships are independent of these groups.
The full root inventory is still paged, with files loaded on approach.
