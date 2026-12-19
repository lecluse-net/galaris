# 0343 — One Rust server throughout the product lifecycle

Rust owns the API, workers, schema, upgrades and server tests. Development,
installation, backup, CI and release qualification must work from the current
source snapshot without reconstructing a second server or fetching Git history.

Process keeps two dedicated execution images in `process-runner/`. CPython
activities and pure Monty calculations run on a dedicated host. Rust sends
only selected inputs to the pinned supervisor origin and accepts typed output
after a stop receipt. No activity can select a host, image or credential.
The installed server has no local interpreter fallback. Transfer of attachments
and external Service calls from scripts require separate authorization and
receipt handling, and stay unavailable on this path.

Native upgrades use an installed Rust image or a source snapshot that builds
one. Operators of older layouts must converge on a compatible intermediate
release before upgrading. Startup refuses incompatible containers. A version 3
qualification binds the installed and candidate Rust digests, the frontend and
the browser evidence. Earlier paired proofs cannot authorize promotion.

## Verification and retired checks

- `make tests-process-python` runs the real Rust API, a disposable PostgreSQL
  instance, the supervisor's TLS handler and both sandbox images. The fixture
  replaces the dedicated Docker host and simulates lost replies. Supervisor
  tests exercise interrupted removal. The optional endurance campaign still
  requires a dedicated test host with gVisor. This does not qualify the
  previous broker's MCP, file or REST effects.

- The backup and restore rehearsals exercise the native CLI, archives, real
  document writes and independent restore. Upgrade rehearsals seed the previous
  Rust binary and repeat convergence. The populated DbAdmin probe injects
  synthetic historical rows, encrypted values and a concurrent session lock.
  It cannot certify every historical schema.
- Authentication uses an independent client with synthetic Fernet, bcrypt,
  JWT, refresh family, API token and MFA data. The Rust API must resume and
  revoke credentials over HTTP and Socket.IO.
- Native provider, Chat and Work tests own inference behavior. Comparing two
  server implementations, invoking the retired embedded SDK, and exercising
  its private object model are no longer test objectives. Offline synthetic
  memory scoring remains independent. Real-provider pilots and administrative
  probes tied to private imports need new API clients before use.
- Web Push, Code, Service skill generation and Work use their deployed routers
  in integration tests. The retired pilot no longer needs a separate HTTP 405
  on Web Push, a wildcard grant for new skills, a wake for a second scheduler,
  or a recovery command for a foreign lease. Historical rows are seeded directly.
  The tests still require a replay to preserve the original grant and attempts,
  an authorized edit to keep the draft's origin, and the worker to reject
  forged or incompatible tickets.
- Browser checks use an isolated PostgreSQL database per engine. They verify
  the persisted effects of Chat approval, project task creation and dispatched
  Work. Browser contracts that depended on injected server routes require
  new fixtures. These checks do not certify those workflows. Other journeys
  can create a synthetic account directly in the isolated database through
  `e2e/account.mjs`. Process citations verify persisted links and the absence
  of new attachments. The editor now also supports adding an internal
  attachment explicitly, so the former button-absence check is obsolete.
  The proxy test checks readiness and Socket.IO. Automatic slash redirects
  from the retired framework are no longer part of the routing contract.
- The IDE browser test covers the actual editor. Native Console transport and
  administration tests cover SSH and grants. They do not prove the former
  injected gateway's end-to-end IDE behavior through both proxies.
- Old coverage thresholds, mutation scores, injected audit probes and unit
  tests of internal services cannot establish Rust parity. Use current domain
  tests and explicitly record missing workflow coverage.

Standalone utilities, language support, demonstrably required data compatibility
and historical decisions remain independent of the application server.
