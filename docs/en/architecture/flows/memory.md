<p align="right"><a href="../../../fr/architecture/flows/memory.md">Français</a> · <strong>English</strong></p>

# Memory Flow

Durable memory is a governed Galaris domain. A driver or bridge never reads its storage
directly and never decides the scope of a session on its own.

Personal memories belong to one agent and cannot be shared. `app.document` owns
documents and their shared summaries, without requiring a Memory item. The native
graph may reference them and rechecks their source permissions on every read.
Its optional index covers a Text document and its summary as one result, without owning
their contents or permissions. Document retains direct discovery without this index.
Data documents retain native JSON retrieval and `data://` pointers; a graph reference
does not add them to general memory recall. Their current summaries remain readable
through the common Document contract, with their actual media type.

Updates and acquisitions carry no free-text `reason` comment.
History retains content, versions, authors, work items and dates. Document append retries
are recognized through an internal `document_append` marker; DbAdmin converts legacy
revisions before removing their reasons. Dream's `retention_reason` eligibility
criterion remains enforced.

Memories are described by their content and provenance, without the retired
`memory_type` field. When removing it, DbAdmin normalizes only machine-owned fields in
memory metadata, memory Dream checkpoints and memory extraction Lab experiments.
Keywords, authored JSON content, tested values, schema examples and defaults,
source captures and call journals are preserved.

## Read Before an Execution

Requests depending on a preference, decision or resumed project require prior evidence: when
it is missing from context, agents are instructed to search before answering or acting.
A focused search may be followed by at most two complementary searches.
The temporal agenda and ordinary Memory brief have separate budgets.
Character budgets and access remain strict. Large documentary tables
retain column labels in their passages. Corrections preserve old evidence unless erasure is explicit.
See [0249](../../../../_bmad-output/decisions/0249-memory-evidence-and-dataset-retrieval.md).

Items may carry an optional `temporal` object (year, month, day, ISO weekday, hour and minute).
All components use Galaris's global timezone (`TZ`); memories store no timezone override.
Missing components are unrestricted; supplied constraints are combined.
Context preparation restricts ordinary recall to unanchored memories and presents dated matches
only through the common Agenda context, without a query-similarity requirement. `/memory/agenda`
projects occurrences with their precision and source URI without creating events, triggers or work items.
ACLs, current validity, contact scope and final admission remain enforced.
`AGENDA_CONTEXT_DAYS` and `AGENDA_CONTEXT_MAX_EVENTS`, in Memory preferences, bound the shared
chronology (10 days and 10 occurrences by default). The ordinary Memory brief does not inject
these items again. `calendar_events` allows wider consultation; `memory_upcoming` retains its
compatibility read with its own lookahead. Temporality is independent of validity and triggers neither notifications
nor expiration. See decision [0144](../../../../_bmad-output/decisions/0144-partial-memory-temporality.md).

The administration list reuses `next_match` through the `temporal` filter on `/memory/browse`.
The UI always applies the filter from the first search, with no option to disable it.
It prefills a single date/time field in Galaris's global timezone. The server resolves edited
local targets in that same timezone; the initial target preserves its UTC instant, including
within repeated hours. Lookahead remains zero and matches display in the global timezone,
independently of the browser timezone. Text/topic/interlocutor filters select unanchored memories.
The calendar branch independently selects matching anchors without requiring lexical or semantic
relevance. Their union is counted, sorted and paginated in SQL before hydration; calendar matches
come first by default. The text recall cap does not truncate calendar results. Responses
include `temporal_window` and a per-result `temporal_match_at` (null for undated memories). Simulations retain current ACLs,
validity and revisions.

```text
app.messenger journal ──► bounded session snapshot ──┐
                                                     ├─► AgentRunContext
PostgreSQL Memory ── ACL/validity ── hybrid ──► brief ─────────┘         │
                                                              ├─► Rig Core history + context
                                                              └─► Hermes MemoryProvider + history
```

The session snapshot is indexed by connection and room. The journal is authoritative as soon as it
contains rows; `Work.messages` and a runtime's history serve only as fallbacks.

The durable brief does not trigger any model. The query first filters by owner, direct access,
public visibility, validity dates, and contact scope. The Agent profile
projection remains excluded from the brief, since identity and personality already come from the
canonical profile in the system prompt, but it remains available to explicit search. Lexical
evidence and semantic similarity order admissible candidates; a low score alone does not empty
recall. Results may be empty when no admissible candidate is available. The final item and
character budgets remain strict, and each excerpt carries the logical
identifier and its sources.

Final admission checks each result independently within one SQL `READ COMMITTED`
snapshot: its revision, content fingerprint, permissions, validity and graph path links
must still match. A valid result does not readmit another obsolete occurrence of the
same UUID, including when pages overlap. Paginated search also attaches each excerpt
to its own revision. Changes committed after this check apply to subsequent admissions.
Revision and path proofs are passed as bound data to a fixed-shape query:
increasing the result count does not multiply the SQL branches to compile and plan.

The Topic is a ranking prior, never an implicit access boundary. With a current canonical Topic,
its memories receive the maximum thematic signal. Without a current Topic, the query vector
preselects the closest public Topic among those containing a memory accessible to the agent, only
if its similarity reaches `0,55`; its similarity bounds the prior's strength. In both cases, the
authorized global path remains merged so that a thematic ranking error cannot hide a genuinely
relevant memory.

The lexical query is never the Work's complete objective. It is derived deterministically and with
bounds: the structured Goal title when one exists, otherwise the work item label, and finally a short
excerpt of the objective as a last resort. For a conversation round, technical sender prefixes and
the Agent code are removed; the semantic seed adds at most the two immediately preceding
canonical messages to resolve “try again,” “it,” and other references to the previous turn.
For a French or English pronoun or continuation, the lexical query can also reuse the last
distinct human message among the six recent messages (at most 600 characters), retaining
its 18-word/240-character limit. Agent replies do not supply that lexical subject. An explicit
topic change excludes old history from both seeds; a named Work and structured Goal title
remain independent of this continuity. History helps search; it does not prove a fact. For a
human Messenger Work, the contact's canonical UUID bounds the search; its display name, native
identifier, and bridge code are therefore not repeated in the semantic seed. Cycle suffixes are
removed so that a new cycle can retrieve previous ones. This reduction prevents a long prompt from
becoming an FTS conjunction that is impossible to satisfy.
Lexical candidate generation joins significant terms with `OR`, then ranks them by FTS coverage.
When the vector provider is unavailable, the fallback can therefore offer the best partially
matching memories instead of requiring every query word.

The stored `search_vector_folded` FTS projection normalizes accents and compatible
Unicode forms at write time. The query is normalized before tokenization. Recall
strengthens explicitly capitalized name groups and their complete sequence matches,
then rewards missing query terms and identities.
These signals require no additional search or model call and preserve temporal
anchor priority. They remain heuristics: homonyms, unknown aliases, pronouns and
historical dates need further evidence. See decision
[0158](../../../../_bmad-output/decisions/0158-indexed-memory-query-evidence.md).

For an indirectly named person, positive statements between two full names can
identify the target in already readable excerpts. The relationship category must
match the request; negated, quoted or uncertain statements provide no such evidence.
A supported complete affirmative clause between the names is required, including
when checking contracted negations.
Only a uniquely identified target name receives this priority. Ranking then
prioritizes the target and relationship rather than only the named
reference person's profile. A neighbour already obtained through a strong confirmed
link may supply the role without a query word when its title starts with the resolved
full name. Scope restrictions still apply. Once the identity is covered, missing
requested terms take priority. Repeated excerpt word sequences are downranked without
merging or deletion, preserving numbers and negations. Translations and paraphrases
are not automatically treated as equivalent. No search channel or model call is added.

There is no memory space. Each standalone memory belongs directly to an agent and remains
private to that agent. Sharing applies to documents and their document-owned summaries, never to private memories. Structural projections retain their domain's visibility rules.
Automatic acquisitions remain private and create no sharing grants.

### Scope of Conversational Memories

A Topic has a public and global `MemoryItem` projection. Each observed interlocutor separately has
a private `MemoryItem` node, deterministic for
`(agent, bridge, remote identifier)`. Every automatic extraction first waits for a Topic. Upon
extraction, a conversational memory is sealed to the contact by `MemoryContactItem`, and
`MemoryTopicContactScope + MemoryTopicContactItem` records the exact membership.
Governed acquisitions and writing tools reuse this server-side scope upon creation:
two interlocutors stating the same fact obtain two distinct memories, each sealed to its contact
record, with no exposure window while waiting for Dream.

```text
Public Topic ───── topic_contains ────► private memory
      └──── topic_involves_contact ───► private contact
private contact ─── contact_contains ──► private memory
```

The novelty recall filters on the Topic/contact pair. A memory already linked to one contact cannot
be attached to another.
The `topic_contains`, `contact_contains`, and `topic_involves_contact` links are graph projections
useful for navigation. The last one makes the structural pair directly visible, but a join on
these links never replaces the exact scope.
A conversational source without a proven contact remains ineligible. The absence of a Topic blocks
the three automatic Work, text-round, and Voice-turn extractors, without changing explicit tool
writes or the separate learning contract.

## Independent documents and graph references

`app.document` owns titles, content, shared summaries, keywords, optimistic locks,
permissions and content versions. Summaries and keywords are current metadata without
separate history. Dream uses configurable size and cumulative-change thresholds to describe
resources, preserving manual summaries. `front/app/document` owns the library and editor. API
operations use `/documents`, and summaries use `/documents/{id}/summary`. Existing
documents retain UUIDs, `document://` URIs, bytes, authors, dates, attachments and URLs.

Creating a document does not require a `MemoryItem`. The native projector can create
a reference node and references to folders and attachments. Revocation applies at
read time without waiting for projection; forgetting a reference does not delete its
source. A personal memory about a document is a separate object private to its agent.
Existing shared summaries are not silently assigned to an arbitrary agent.

```text
file_create(document://) -> private Document and Document history
    |-> file_read / file_edit / file_append -> Document permissions and revisions
    |-> document_sharing / document_share -> Document recipients and grants
    `-> optional notification -> native Memory graph and index
```

Bounded document reads and edits use HTML blocks. `expected_revision` protects
content; `expected_lock_version` protects ACLs. `file_delete` deletes the document
according to its owner's permissions and protections; `memory_forget` does not
delete document sources.

DbAdmin actions `app.document.independence_preserve`, `independence_transfer` and
`independence_retire_policies` archive, transfer and retire the previous Memory
policies. Required historical action identities remain resumable. A damaged archive,
a source edited after preservation or an incomplete postcondition blocks contraction.
Previously shared memories become documents with the same access rights; private
memories retain their agent. Archived resource pointers remain protected from orphan
cleanup. Purging archives is a separate operation. See
[decision 0223](../../../../_bmad-output/decisions/0223-memory-document-independence.md).

Before delegation, the owner explicitly shares the document and then places its UUID in the child
Work's objective. Agents keep provisional notes in the document and separately promote genuinely
durable conclusions with `memory_remember`.

The `app.agent` context registry is fail-open. It prepares a single shared value. Hermes receives
this exact value through the projected provider and does not recalculate it; the internal harness
receives it in the `AgentRunRequest`.

When the Galaris provider is active, generated configuration disables `MEMORY.md`, `USER.md`, and
the native `memory` tool by default. This policy is a default, not a lock: `hermes.default.config`,
then the agent-specific Hermes configuration, can explicitly reactivate either store or keep the
toolset disabled. The per-agent override always takes precedence.

The same provider adds a common system policy to drivers. The model must examine the brief, then
call `file_search(memory://)` only when durable context could materially change the work and the
brief is insufficient. A `high` or recurring Work requires this evaluation, never the call itself.
Transactional state remains read with the tools of its domain. An explicit search uses a short query
and the single hybrid strategy.

The injected brief presents itself as already retrieved and asks the model to consult it before any
new Memory search. Without changing this selective policy, the descriptions of `file_search` and
`memory_remember` make two voluntary uses more salient: explicitly searching for missing or
insufficient durable context, and spontaneously memorizing durable information likely to help a
future conversation.

## Single Two-Way Hybrid Recall

```text
API /memory/browse without text ───────► ACL/validity ──► SQL filters ─► page
                     with text ───────► bounded hybrid recall + temporal anchors

API /memory/search + MCP/voice/brief + any file_search(memory://)
       ├─► thematic path ──► FTS + exact cosine ─┐
       └─► global path ─────► FTS + exact cosine ─┼─► weighted ranking ─► diversity ─► results
                 strong confirmed links ──► reranking┤
                 sources + link centrality ─────────┤
                                                     │
              model/index/provider unavailable ─────┘
                                      signaled two-way lexical fallback
```

The hybrid mode is the sole strategy for bounded search surfaces (`/memory/search`, automatic
brief, MCP tools, and Voice). `/memory/recall` is a deprecated HTTP alias for the same contract.
It merges lexical and semantic candidates, returns the most relevant semantic chunk as the excerpt,
and indicates `mode`, `degraded`, and `degradation_reason`. No caller can deliberately degrade it
to lexical: this path is exclusively an automatic fallback when the model, provider, or semantic
index is unavailable. For `memory://`, the generic `mode` parameter of `file_search` therefore
does not change this strategy. The `/memory/browse` list uses hybrid recall with a text filter, at most 500 undated
results and a truncation indication. Without text it browses undated memories matching the
filters; temporal matches are added separately. Bounded recall announces neither an exact
total nor exhaustive pagination.

Version `memory-query-evidence/v14` merges FTS and pgvector in the current Topic when present,
then in the authorized global scope. Informative query terms, their rarity, named identities
and exact titles dominate ranking, complemented by semantic similarity. Topic, confirmed links,
sources, freshness and centrality supply secondary context bonuses. Diversity favors terms,
identities and facts not yet covered. A low lexical or vector score alone does not remove
authorized candidates.

Canonical `memory://` and `document://` references embedded in prose remain exact anchors,
prioritized before candidate limits. Concise queries preserve whole URI tokens even late in
an objective or behind a different Work label. “My email” uses the server-owned correspondent
UUID; invoice numbers and address-book requests do not trigger that identity rule. Simple
coordinate questions and standalone identities use exact reads without embeddings or directory
reranking. Richer questions retain hybrid retrieval. Standalone acknowledgements do not replace
the last human subject of a follow-up; explicit topic changes remain barriers. Access, validity,
revisions and source admission are always rechecked.
See [0258](../../../../_bmad-output/decisions/0258-contextual-resource-identity-recall.md).

Centrality accounts for accessible links around the candidate, including
outside the top-k. Automatic injections create no
co-use association: being presented together does not prove a business relationship. The pool is
48 candidates and the result contains at most eight items by default; the pool, weights, and
diversity are configured exclusively by the global Params in the Memory section. A diversity
selection penalizes results that are too similar and keeps only one representative of near
duplicates. Its threshold is the single `MEMORY_DUPLICATE_SIMILARITY_THRESHOLD`, shared with
acquisition, duplicate and contradiction findings, and automatic merges including Dream contacts;
it cannot be overridden per call. The internal
detailed result exposes each hit's sources and the numbers of thematic/global candidates and
results. An exact contact also bounds the global path: it accepts memories from that contact in
other Topics and autonomous non-conversational memories, but excludes any memory sealed by
another interlocutor. Without a contact, the global path retains ordinary ACL recall.

After these textual and vector ranks, recall inspects at most one hop from their candidates through
confirmed `MemoryLink`s (`suggested=false`) whose confidence reaches `0,75`. This `graph_link`
path, weighted at `1,1` and modulated by link confidence, enriches candidate context. A neighbor
without its own lexical/vector result can become evidence when accessible excerpts identify
one unique relational target; ambiguity, negation and uncertainty never arbitrarily select a
person. Confirmed structural paths can also supply passages matching query terms.
Lexical fallback ranks partial matches by FTS coverage without requiring every word of a
long query. These paths retain the same ACLs, validity and contact filters, then pass final
revision and path admission. A link,
even with confidence `1,0`, can therefore never bring a memory sealed to Paul into Jacques's
current recall.

A positive `topic_membership_candidate` proposal creates no candidate and does not define canonical
membership in a Topic. When a memory is already a candidate through an authorized path, however,
it adds the `suggested_topic_link` source and contributes to the graph signal by its confidence
multiplied by `MEMORY_RECALL_SUGGESTED_LINK_WEIGHT` (`0,25` by default). Anomaly, merge, and
separation signals remain excluded from ranking: their meaning is not unambiguously positive for
memory relevance.

The common brief and `file_search(memory://)` resolve the Work's Topic and contact record, or
those of the conversational turn, on the server side. For the automatic brief, the contact record
alone constitutes the identity boundary, and its label does not pollute the thematic query. An
explicit search may still use a name as a lexical term, without making it a boundary: the boundary
remains the contact's exact UUID and persisted membership.

Public `memory_role=topic` projections remain excluded from factual recall. The agent's
structured Contact cards are searchable and presentable in the brief and `file_search`.
Display names provide lexical identity evidence without the card-title prefix. This widens
neither another agent's private directory nor another correspondent's personal facts.

The vector branch applies owner, grants, visibility, dates, and types in the SQL query before
distance calculation. It considers only chunks whose `model_key`, dimension, and
`source_fingerprint` match the current model and memory. pgvector search remains exact. The brief
keeps a short lexical query but passes the full objective, bounded by Param, to the embedding.
The executable benchmark accepts different semantic queries and pools to compare quality and p95
latency between a concise scope and an expanded scope. It also covers preference, contact,
procedure, correction, expiration, forgetting, inter-agent ACL, and lexical fallback; its baseline
reaches `recall@5 >= 90 %` without leakage. An ANN index under ACL filters will therefore be
introduced only after measured degradation on representative volume.

`access_count` and `last_accessed_at` measure only memory actually presented to an LLM, through the
common context or through `file_search` and `file_read`. Administration API and UI searches,
consultations, and sorting are always neutral, with no option allowing the client to change this
rule. These usage writes are atomic and never change `updated_at`. For a `MemoryItem`, `updated_at`
means exclusively the last effective modification of the payload or keywords; owner, title,
visibility, grants, provenance, and other metadata do not participate. Internal recalls used by
Dream to avoid duplicates never count as useful accesses.

`created_at` represents the memory's original date when a reliable producer provides one. Dream
passes it the creation date of the source Work, even when that historical Work is analyzed later.
Acquisition records, sources, and revisions retain their own write date to preserve the audit trail.
During a merge, the item retains the oldest known original date.

Usage distinguishes `context`, `search`, and `read`. The execution result additionally retains only
the short query, the numbers retrieved and actually injected, truncation, and the UUIDs of
injected items; the injected text is never copied into this metadata. The interface thus presents
the automatic brief separately from explicit `memory_*` calls.

## Acquisition, Dream, and Automatic Extraction

Vector similarity proposes duplicate candidates; at acquisition it never establishes full
equivalence. Without an affirmative configured decision, the new fact is retained. Dream can
produce one atomic `fact`: authorized `subject_ref`, snake_case `predicate`, typed scalar
`value` or `{ref: URI}`, optional `negated` and `unit`. An omitted subject means the current
contact or owning agent. The server stores versioned `metadata.atomic_fact`, generates the
HTML view and persists `fact_subject`/`fact_value` links. Author, date and citation stay in
provenance. Exact scoped atoms reuse identity without an LLM, under a transaction lock;
homonyms and different properties remain distinct. `memory_remember` and the Hermes transport
reject free prose. Explicit summaries, terminal capture and Dream also extract atoms;
capture checkpoints extraction before application. Human notes and historical checkpoints
remain compatible. A complementary property creates another atom, including typed legacy
`ENRICH` operations.
`CONTRADICT` retains a distinct claim and link; existing content is not automatically declared
false or erased. Managed projections and another agent's memories cannot be enriched this way.

Among confirmed equivalent candidates, a source-backed representation wins over an ordinary
copy regardless of age. Maintenance requires proof of the complete fact before absorption;
independent authoritative resources remain distinct. Source content, revision and access stay
unchanged. Absorbed private evidence stays in the private journal/finding. Only direct resource
representations are protected against generic forgetting: a link or citation does not protect
an ordinary fact. Detected coordinates are rejected in generic memories and handled by Contacts,
whose cards remain searchable. Mixed coordinate/preference writes are rejected atomically with
guidance to submit the independent fact separately. Historical notes are not bulk rewritten.
See [0257](../../../../_bmad-output/decisions/0257-atomic-memory-facts-and-source-priority.md).

Extraction includes successful child work items and Goal-cycle work items with their producing identities.
Prepared instructions, delegated work and Goal instructions remain attributed to AI; AI-only
sources cannot create human personal facts, preferences or corrections. Capture opt-out
propagates through Work lineage. Service evidence remains distinct from final claims. Already
acquired document analyses can be reused without new analysis, checking agent, URI, version
and access. See [0228](../../../../_bmad-output/decisions/0228-work-discovery-and-memory-continuity.md)
and [0229](../../../../_bmad-output/decisions/0229-memory-evidence-and-context-budgets.md).

`memory_sources` is the provenance association between a memory and its canonical activity. Each
row retains the extensible `source_kind + source_ref` identity and, as applicable, carries a typed
foreign key to `work_items` or `conversation_rounds`. These two relationships are many-to-many: an
activity can produce multiple memories, and a reused or merged memory can be confirmed by multiple
activities. A creation, update, or merge always adds the new source without rewriting the content
during a simple merge. Memory tools called from a text or Voice round use the persistent round
injected on the server side; they fall back to `agent:manual` only when no canonical Work or round
exists.

The FKs use `ON DELETE CASCADE` only on the provenance row: physically deleting an activity removes
its association, never the `MemoryItem`. Ordinary writes directly populate the typed FK when the
canonical source exists.

```text
explicit producer
(Memory page, memory tool, Hermes write)
  → idempotent acquisition journal
  → security filter + deterministic decision
       ├─ create      → new item + source
       ├─ update      → new revision + source
       ├─ link        → explicit relationship
       ├─ contradict  → new item + contradiction link
       └─ skip/unsafe → audited automatic rejection
```

Direct writes reject recognized credentials in content and metadata, with a diagnostic that
contains no sensitive value. Detecting a `secret:` assignment requires a field boundary:
the word in ordinary prose remains accepted. Private keys, tokens, Bearer credentials and
other credential assignments remain filtered. Automatic extraction redacts recognized material
or discards an unrecoverable result before storage.

An admissible acquisition is applied immediately. There is neither a validation queue nor a human
question in Galaris: messaging-channel interlocutors are generally not interface users and could
not answer such a request. The internal journal provides idempotency, provenance, and recovery
after interruption; a transient technical state is resumed by the worker and is never exposed as a
decision to be made.

Exact content deduplication preserves an identity only when both `valid_from` and `valid_until`
match, including missing bounds. A fact confirmed again with a different validity interval
therefore does not reuse an expired memory. The old memory retains its dates and provenance
and remains excluded from recall.

### Separate Procedural Learning

The agent’s periodic retrospective can use observed Memory usage to inform its proposals. Learned procedures
and their evidence belong to personal packages in `app.skill`.
See [decision 0302](../../../../_bmad-output/decisions/0302-weekly-agent-retrospective.md).

Memory search in work items is entirely detached from their termination. The
`app.dream` mechanism `memory.extract_work` takes one successful root work item per cycle that has not
yet been scanned, is attached to an agent and a topic, is outside a Goal, Voice, and explicit
capture refusal, presents the small model with a bounded hybrid recall of already-known memories,
the exact human sender identity when available, and, when one exists, the next-turn objective of
the same conversation as a clue to the actual result. It retains as duplicate candidates only
matches that reach the single `MEMORY_DUPLICATE_SIMILARITY_THRESHOLD`. It checkpoints one
structured decision and then applies each operation with a stable identity.
This decision creates an absent fact (`CREATE`), adds the source to a candidate memory without
rewriting it (`LINK`), or abstains with an empty list (`IGNORE`). The server rejects any target that
was not part of the recall, excludes Topic projections, and offers as a `LINK` target only
a memory owned by the current agent. The model must still verify the identity of the fact: a theme,
a related decision, or partial overlap is never sufficient. A conversational attachment may
complete the contact and Topic of a global memory belonging to the same agent, but can never cross
another contact's boundary. During application, `app.memory` recalculates correlation from the
exact content of each proposed fact: below the threshold it creates a new item; at or above the
threshold it keeps the existing item and adds only the new `MemorySource`. A `CREATE` decision
merged in this way is audited as the actually applied `LINK` effect.

Each creation must declare high future utility and a closed retention rationale: explicit
preference, stable personal fact, decision or commitment, recurring constraint, reusable
procedure, explicit correction, or durable relationship. The server removes any proposal without
both signals. The prompt excludes public dossier or research facts, deliverable summaries, and
one-off details. Each response must be one complete JSON object. A first invalid response triggers a
bounded corrective retry; a second invalid response fails preparation and can never produce a
successful receipt. Each applied creation or attachment remains an effect of the receipt, but server
results also checkpoint, for each operation, the memory UUID and the `stored` or `merged` status.
A rejected operation, an unavailable source, or incomplete evidence fails application and preserves
the receipt for replay: a proposal alone can no longer count as a write. Older successful receipts
that contain operations without this evidence automatically become eligible again and are reapplied
with their stable idempotency keys. Interface totals separate new memories from attached sources
and read only application evidence. Other Dream effects, notably Topic association, are never
counted as memories. An empty list leaves a successful-scan record. The mechanism exposes no tool
to the local model, stops as soon as a Voice conversation starts, and is available only when
`MEMORY_CAPTURE_ENABLED` is active.

`memory.extract_work` becomes eligible only after the `topic.classify_work` receipt finishes. The
same subject therefore does not appear simultaneously as an in-progress classification and a
remaining extraction; the counter of unscanned work items directly uses the extraction mechanism's
states instead of subtracting all receipts from all terminal work items.

The language of generated content follows the durable source: `Work.data.language`, detected by the
dispatcher from the conversation, or `VoiceConversationSession.language` for Voice.
Structured prompts enforce this language for the titles, descriptions, content, and keywords of
folders and ordinary memories. Deterministic sections use the same code, and the final item
retains `metadata.language`. `DEFAULT_LANGUAGE`, already stored in the PostgreSQL settings, is used
only as a fallback when no usable source language exists. This behavior does not implicitly
retranslate historical memories, so as not to rewrite durable memory without new provenance.

The Dream scheduler requests only one operation at a time and rotates the starting point among
available mechanisms. After each operation finishes completely, it waits
`DREAM_POLL_SECONDS` before starting another. A long LLM call therefore does not reduce this
breathing interval; the same duration is used as the polling interval when no subject is available.

`app.memory.link_reconciliation` makes no inferences. It rereads every provenance from a classified
Work, round, or Voice turn, then attaches the memory to the canonical Topic. A conversational
source additionally uses the exact contact and the authoritative Topic/contact scope. The same
service projects the direct `topic_involves_contact` edge and reconstructs `cycle_of` and
`result_of`. It compares a desired state only with links carrying its `projection_key`, so reruns
create, update, or remove obsolete projections without touching explicit links or memory ACLs.

Targeted mode accepts a `MemoryItem` UUID and processes its incoming and outgoing edges. Each
successful Dream operation can register these nodes in the durable Memory worker. The
`MEMORY_LINK_RECONCILIATION_TRIGGER_MODE` parameter chooses between manual only, after Dream,
scheduled, or both. Scheduled global mode respects
`MEMORY_LINK_RECONCILIATION_INTERVAL_HOURS` and is registered only when neither a work item nor a Voice
conversation is active; if load returns before execution, the job is deferred. The
`GET|POST /api/memory/link-reconciliation` routes expose its schedule and latest state; `POST`
immediately executes a global sweep in the current request, with no durable job or inactivity
guard. The reconciler's transactional lock serializes this launch with any concurrent scheduled
sweep. The command
`make rebuild-memory-links ARGS='--item-id <uuid>'` exposes the same contract to operators.

Messenger conversations and Goal work items can thus be examined without automatically promoting their
complete summary: only an element satisfying the durability contract becomes a memory.
Deterministic Goal projections remain the structured authority for their cycles.
Explicit calls to `memory_remember` or `memory_summarize` remain immediate.

`memory.extract_conversation_round` applies the same contract to classified text and Voice rounds.
It separates the current round from at most five preceding canonical messages. All acquisitions
retain the provenance `conversation_round:<uuid>`. Realtime audio rounds without a transcript are
ignored, since their durable promotion remains explicit through Memory tools.

## Thematic Folders and Manual Administration

`app.topic` classifies work items and Voice sessions into global folders, then projects each folder as a
public, ownerless, source-managed `MemoryItem`. Private memories remain private: the
`topic_contains` edge grants no access to the neighbor. Folder reading uses `TOPIC_ACCESS`;
creation, modification, deletion, merging, and splitting use the separate administrative privilege
`TOPIC_EDIT`.

Classification mechanisms first try reuse through a structured output that permits no creation.
The candidate list is ordered by RRF fusion of lexical relevance, proximity to only the public
pgvector projections, and popular folders serving as anchors. A missing model or index preserves
lexical and popularity ranking. Distance never chooses the folder. A second inference proposes a
new folder only after this pass fails; a deterministic similarity filter and transactional lock then
prevent near-duplicates and concurrent duplicates.

The reconciler's `memory.topic_maintenance` family processes the current index snapshot.
Without an LLM and without published content, it produces at most 100 signals per category:
attachment of an orphaned memory, member distant from the anchor, nearby public Topics, and stable
private groups sufficiently separated to suggest a split. Private groups are calculated by owner
and never form a public or inter-agent centroid. The reserved
`topic_*_candidate` and `topic_membership_anomaly` relationships carry `suggested=true`, the
model, the version, and bounded evidence. Reconciliation replaces only these generated
suggestions; it never creates, moves, or deletes a canonical `topic_contains`.

`DREAM_TOPIC_CREATION_MODE` controls the effect of a remaining proposal. `forbid` leaves the
activity unclassified, `auto` creates immediately, and `propose`—the default value—opens a
persistent Messenger interaction. The original user chooses whether to create, reuse one of the
checkpointed UUIDs, or leave the activity unclassified. A proposal without a human route remains
unclassified; its key linked to the Dream receipt prevents duplicate sending during recovery.

A merge moves all `topic_contains` edges to the target, reassigns work items and Voice sessions, then
forgets the source projection. A split is a manual partition: the administrator creates the new
folder and explicitly chooses the memories whose edge should be moved; the others remain in the
source folder. Memory content, UUID, owner, visibility, and grants never change. The public
projection is the only `MemoryItem` carrying the canonical `topic_id`, with `ON DELETE CASCADE`;
both ends of `memory_links` in turn cascade only to the edges. The memory node at the other end
never depends on the link and survives. All other `topic_id` values—work items, sessions and Voice
turns, Messenger journal, and rounds—use `ON DELETE SET NULL`. Because the API archives the Topic
instead of physically deleting it, its service explicitly applies the same policy: it purges the
derived projection and its edges, preserves linked memories, and resets all references to `NULL`.

## Canonical Data Projections

```text
Agent ───────────────► profile record ──────────────┐
Goal ────────────────► description and progress ────┼─► private, source-managed MemoryItem
GoalCycle + Work ────► report ──────────────────────┤          │
Messenger sender ────► contact record ──────────────┤          ├─ UUID retained on Agent/Goal/Cycle
assigned/successful Process ► procedure/result ─────┘          │
                                                              └─ hashed source identity for contact
```

`Agent`, `Goal`, and `GoalCycle` remain the sources of truth for their structured data. Memory
builds Markdown pages from them to make their information useful to drivers' common recall, without
moving or duplicating business data entry. Keywords are entirely deterministic: source type,
identifiers, owner agent, status, cycle number, and verdict. The Agent record contains identity,
personality, and job description, but never keys, tokens, passwords, Hermes configuration, or other
technical secrets. The Goal contains its description and canonical tracking data. Each cycle
contains its report, evidence, verdict, and Work result, including when that work item is subsequently
archived. To ensure that a Goal with thousands of cycles never causes an unbounded load, only the
100 most recent cycle projections are retained. The window is calculated by `sequence`; when it
advances, the outgoing projection is forgotten and its `goal_cycles.memory_item_id` becomes null.

A second, deliberately smaller projection represents each human sender observed by Messenger as a
contact record. Its address is exactly `(messaging_id, user_id)`: the canonical bridge code and
case-sensitive native identifier. `owner_agent_id` isolates the private record without becoming a
property of the human. The source key is the SHA-256 of a versioned canonical JSON containing these
three values; it therefore does not expose the native identifier in the constraint or technical
errors. The content retains only the display name, messaging service, and identifier, never the
connection, room, or message text. A new non-empty name revises the same record; an empty name never
replaces a known name. An identical observation creates no revision.

`memory.project_process` projects each assigned `ProcessDefinition` and the output of each
successful `ProcessRun` into private memory without an LLM. Input, raw
snapshot, tokens, and callbacks are never copied. The output passes through the recursive Process
sanitizer, then is bounded to 12,000 characters. A result is linked to its definition by
`result_of`; only the last 20 successes per agent and process are retained. Deleting or removing
an item from the window forgets the projection, not the canonical source.

A projection carries `source_managed=true`, remains private, read-only, and without a grant. Neither
an agent, an administrator, nor the UI can modify it, share it, link it manually, or forget it. A
source modification registers a durable job that recalculates the page and creates a revision only
if its content or metadata changed. Deleting the source calls the internal forgetting path.
Rebuilding also reconciles orphaned projections if the event could not be processed. Cycles are
linked to their Goal by `cycle_of`.

Logical UUIDs are stored in `agents.memory_item_id`, `goals.memory_item_id`, and
`goal_cycles.memory_item_id`. The deterministic identity `(managed_source_kind, managed_source_ref)`
allows an existing item to be reattached if this pointer is missing, without creating a duplicate.
Dataset synchronization fills missing links, and the worker reconciles them at startup. Contacts
add no source column: their deterministic source identity attaches them directly, and the
Messenger journal is used for replay. The explicit procedure is:

```bash
make rebuild-source-memory                         # missing UUIDs only
make rebuild-source-memory ARGS='--all'            # refresh all projections
make rebuild-source-memory ARGS='--recreate --provider native'
                                                    # recreate with a selected provider
make rebuild-messenger-contacts                     # replay human senders
make rebuild-memory-index                           # missing semantic index
make rebuild-memory-index ARGS='--all'              # full background recalculation
make rebuild-memory-links                           # deterministic links from their sources
```

`rebuild-memory-links` refuses to create an edge while a work item or Voice session that already has
memory provenance lacks a thematic folder. It requeues exhausted classifications, then must be run
again after Dream completes this phase. After this global barrier, it reconstructs the `cycle_of`,
`result_of`, `topic_contains`, `contact_contains`, and `topic_involves_contact` edges from canonical
Goals, Processes, work items, Voice sessions, Topics, and Topic/contact scopes. Manually entered links
and relationships resulting from a consolidation decision cannot be deduced from these sources and
cannot be recreated after a full SQL deletion.

Goal MCP tools remain necessary for exact reads, commands, current states, and membership checks.
Memory is a recall and search projection, not a replacement transactional API.

Messenger messages, connections, rooms, authentication identifiers, LLM/tool configurations, and
Lab diagnostics are never projected automatically. The minimal contact record for human senders
contains no conversation text. Terminal work items and transcribed Voice turns are examined gradually by
Dream. Process is the other bounded and deterministic exception described above.

## Storage and Forgetting

Node URLs are associated exclusively through `memory_urls(id, memory_node_id, url)`.
`memory_items.primary_url` is a nullable text column identifying the preferred preview
source. Transport catalogue observations reference a URL row through `memory_url_id`,
without a direct node FK; metadata and `MemorySource` no longer duplicate locations.
The node's `file_sha256` stores the SHA-256 of complete bytes for every file format,
including attachments. A new copy preserves the primary URL; moves update it and
deletion selects a remaining location, or `NULL`. A DbAdmin action transfers existing
associations before contraction. See [decision 0159](../../../../_bmad-output/decisions/0159-memory-url-associations.md).

Nullable `file_media_type` and `file_size_bytes` describe the original file,
separately from the editorial record's format and size. A unique index protects
each node/URL pair, and a deferred FK enforces primary URL membership. Usage
records reference work items through a nullable FK that preserves the audit on deletion.

`MemoryItem.id` is the stable logical identity. Current and historical native text is
stored in PostgreSQL `content` columns in the same transaction as its metadata.
Opaque `(provider_code, resource_id)` references remain relevant to external resources
and historical sources; they are not paths. Migration retains `/data/memory` and its
verified SQL backup. See the [text storage contract](../../dev/memory-text-storage.md)
and the [internal file registry](../../dev/file-storage.md).

There is no longer a product archive. Forgetting deletes all related resources, vector projections,
and traces, then leaves only a contentless tombstone. Explicit forgetting retains an irreversible
fingerprint of the content and its source in the acquisition journal: the same information cannot
be relearned automatically from that source, while a different correction remains admissible.

Lightweight maintenance no longer deletes a memory based on inactivity. `app.memory` owns the
policies and `MemoryFinding`s of type `duplicate`, `contradiction`, or `aging`; the
`memory.maintain_findings` mechanism detects and processes them sequentially in Dream during
inactivity. Memory drives; Dream executes. Dream always merges duplicates according to the
configured similarity threshold (`0.92` by default), without an off or manual mode.
The parameter dataset removes the retired `MEMORY_DUPLICATE_MODE` during synchronization,
preserving the stored threshold. Globally disabling Dream suspends this treatment.
Contradiction and aging policies retain `off`, `manual`, and `automatic` modes, defaulting
to `manual`. A one-off manual inspection proposes findings without applying them; automatic
merges and the manual action use the same service.
This mechanism uses no generative LLM and remains excluded from Dream gauges. Duplicates read the current embedding index
or file SHA values. Identical SHA values score 100% without embeddings; fingerprint
acquisition performs no merge. Dream applies its duplicate policy while retaining
URLs, notes, provenance and usage. Ownership and access must remain compatible;
attachments only merge within the same document. Other duplicates apply the same
`MEMORY_DUPLICATE_SIMILARITY_THRESHOLD` as acquisition and recall.
Contradictions additionally require an explainable textual marker.

Applied aging sets `old_at`/`old_reason`. It does not delete the item or remove it from RAG. The
reference date is the last significant modification, never `last_accessed_at`, so that a search
cannot rejuvenate the memories it retrieves. A significant modification or new provenance clears
this marking.

`GET /memory/retention/preview?days=<n>` counts expirations and inactivity in read-only mode, by
type and oldest date. This preview activates no deletion and never modifies `activity_at`; the
delivered policy value therefore remains `0` until an operator chooses a duration based on the
observed data.

A memory originating from a source does not follow these public commands. For Agent, Goal, and
GoalCycle, its deletion is triggered exclusively by deletion of the canonical data. A contact
record persists even if its connection is deleted, since that route does not participate in human
identity. When changing providers, the `--recreate` procedure forgets the old resources, releases
their source identity, creates new items, and then puts their UUIDs back into the canonical tables.

## Surfaces

- Python facade and services: `search_memory(text, agent_id=..., **options)` from `app.memory`
  returns a simple ranked list of `MemorySearchItem` without scores; `back/app/memory/mod.rs` contains
  the detailed engine.
- Administration API: `/api/memory` with RBAC `MEMORY_ACCESS`,
  `MEMORY_EDIT`, and `MEMORY_ADMIN`; `/memory/search` returns the ranked list without scores and
  `/memory/browse` provides paginated lexical browsing. Options absent from
  `/memory/search` come from the current Params; `/memory/recall` remains a deprecated alias.
  `/memory/metrics` exposes the contentless local mirror of counters/histograms,
  `/memory/retention/preview` estimates a policy before activation, and
  `/memory/duplicates/preview` lists, without mutation, files with identical SHA and ordinary pairs above the global cosine
  merge threshold, optionally for an agent, and returns this value in its response.
  `/memory/findings` exposes persistent detections and its `apply`/`dismiss` actions with the same
  revision controls as automatic mode.
- Agent MCP: `file_search`, `file_info`, `file_read`, `file_create`, `file_write`,
  `file_append`, `file_edit` facade over `memory://` and `document://`; business commands
  `memory_remember`, `memory_forget`, `memory_summarize`, and `document_share`.
- Interface: under `/memory`, **List** retains search, filters, content, revisions,
  provenance and links. **Graph** loads lightweight pages without memory payloads.
  Private memories are selected by owner. For documents and attachments, the graph
  joins the existing `share_effective_access` and `file_agent_access` projections.
  Scope follows the selected agent. Its own projection is not shown.
  A public Topic requires at least one memory owned by that agent or an item directly shared
  with it. The interface supports inspection, correction and forgetting without an
  acquisition acceptance procedure.

### 3D graph, loading and recovery

The graph uses Three.js exclusively. Historical 2D camera preferences remain API-compatible,
but no ECharts renderer or 2D selector is active. WebGL context loss displays an error with
a retry of the 3D scene, preserving current data and filters.

Opening loads all known authorized directories with File Share roots, topics and contacts,
without a global cap. The 3D view requests up to 4,000 roots per page using `geometry_limit`.
If the page exceeds 10,000 links or 10,000 conversation edges, the server retries the
same cursor with the standard 500-root limit before placing nodes. `defer_resource_files`
defers only their files, loaded on approach in pages of at most 500 with two concurrent
requests. Moving away stops subsequent pages. A context change cancels reads. One SQL query
per batch reads nodes, links, counts and saved 3D positions. Navigation and restoration use
the agent's local data.
The graph reuses detail previews and reads the server cache for nearby visible nodes.
Each read checks source permissions and uses the indexed file version, the current
document thumbnail or the attachment with `cached_only`. On a miss, the graph requests
generation through the same services as item details. File generation may contact the
provider. Each result replaces its icon independently. For pending attachments, the
graph checks only the cache at increasing intervals, up to twenty times while the node
remains visible. Errors leave the icon in place.

The server computes missing positions. A worker handles legacy responses without 3D
coordinates. Personal coordinates survive paging, zoom, unfolding
and detail closing. The graph uses shared GPU buffers, instanced markers and ribbons,
a spatial index and a bounded atlas. Links and markers share screen coordinates.
After spatial grouping, the graph samples children in stable order. The initial ratio
depends on the distinct child count before grouping. It stays at 100% through 100 children,
follows a power curve down to 5% at 10,000 children and stays at 5% thereafter. The graph
uses the share of the budget corresponding to symbols in view, multiplied by the square root
of local zoom. To limit converging links on large branches, each parent starts with a cap
of 70, 100 or 150 symbols depending on density. Each doubling of zoom adds 10% of the
initial cap, up to 40% extra. With more than 100 individual markers in view, a shared
screen grid reserves space across branches, starting with the selection. Ordinary labels
also avoid nearby symbols in dense views. Omitted children trigger no links or preview
requests. Each retained off-screen neighbor has one selectable edge marker, including
behind the camera. Edge markers never trigger expansion or preview loading. Links
with both endpoints outside the view are hidden. Ordinary titles avoid collisions. Each visible thumbnail
replaces its icon and its longest side matches the icon's screen size. Rendering stops at rest.

Branches with at least eight exclusive leaves fold into counted groups; shared nodes stay
visible. Dense cells form display groups with aggregated relations without changing canonical
identities. Items hidden by filtering, folding or framing transfer weight to visible
representatives, up to four times their diameter. Known unloaded children contribute without
duplicates; representative titles remain visible. Reappearing items remove that weight without
moving nodes.

A left drag on a node rotates the view; on the background it pans laterally. Dragging never
opens details. The wheel preserves the aimed point and orientation, allows travel past a node
and restores the overview at maximum retreat. Pinching, buttons and keyboard retain the same
navigation capabilities. Framing uses rendered markers, depth and viewport dimensions,
including mobile viewports.

Every five minutes while the view is visible and after reconnection, root and visited-directory
inventories are reread in the background. Only confirmed differences are merged; pages received
during that read remain retained. A failure leaves the partial map usable; camera, positions,
filters and branches survive. Explicit access invalidation or a session change removes
protected data.

Personal state retains `camera_3d` and resource branches per user, agent and context. This
is a disposable cache: incompatible formats or invalid coordinates rebuild layout with revision
checks without changing Memory data. Network errors allow retry without restoring an old
camera pose over a navigated view. The prepared server-side regional map remains planned.

Contracts: [batched rendering](../../../../_bmad-output/decisions/0166-batched-memory-3d-renderer.md),
[exclusive 3D and recovery](../../../../_bmad-output/decisions/0168-memory-graph-3d-only.md),
`front/app/memory/components/MemoryGraph.vue`, `graph3dChildren.ts`, `graphRefresh.ts`,
`graphVisibility.ts` and `back/app/memory/graph_state.rs`.

Logfire metrics and the local mirror measure count, mode, degradation, latency, result count, and
characters actually injected. Labels are bounded and never contain a query, text, memory UUID,
room, or interlocutor.
