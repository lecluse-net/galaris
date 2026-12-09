# Coverage after moving database updates to Rust

The Python application keeps tests for its dataset merge, access rules, and
individual historical data handlers. It no longer offers the old upgrade CLI
or an Atlas-backed orchestrator. Python's current integration runs start from a
PostgreSQL database converged by Rust in coexistence mode.

| Retired Python engine checks | Current coverage |
| --- | --- |
| CLI verdict, read-only preview, lock failure, and replay | `bin/test-rust-deployment.sh` and the DbAdmin section of `bin/test-back-rust.sh` exercise the executable against PostgreSQL. `bin/test-update.sh` injects deployment failures. |
| Expansion, contraction, and blocked post-processing after an error | `back-rust/src/core/dbadmin/contraction_tests.rs` and `back-rust/tests/dbadmin/{module-actions,final-convergence}.sh` cover the native transaction, blocked convergence and replay. Atlas subprocess or DDL-plan behavior is no longer a product contract. |
| Enum safety, object inspection, scope, and redaction | `bin/test-back-rust.sh` and its fixtures under `back-rust/tests/dbadmin/` exercise the native catalogue and real PostgreSQL changes. `back-rust/src/core/dbadmin/diagnostics.rs` verifies redaction and bounded diagnostics. |
| Legacy Service names, persisted document format, and Document capability upgrade | `back-rust/tests/dbadmin/{service-naming,document-formats,document-capabilities}.sh` use populated fixtures, failures, and replay. |
| Read and deny Document/Data requests after upgrading or restoring | `bin/test-upgrade.sh` uses the real previous application and candidate Rust DbAdmin, then reads both the migrated and restored resources through the Python API, checking grants, content, revisions, attachment bytes and archived summary. |

These are not equivalent to replaying arbitrary older intermediate schemas.
Historical scenarios for pre-separation Document and Memory, legacy Dataset
bindings and app consent, Agent team/Hermes columns, Goal description and review
references, learned Skill transfer, managed-file conversion, legacy LLM cost
orphan records, and old Process signal tables belong to the previous updater.
Their full interruption, data preservation, and contraction tests remain
reproducible at the last pinned pre-cutover source below. This is historical
evidence, not a supported fallback for a current deployment or proof of native
compatibility with the intermediate schemas.

Run the archived source outside the checkout with synthetic fixtures only. Do
not copy an existing instance's `.env` or Docker overrides into the archive.

```bash
archive=$(mktemp -d)
git archive 4a2b4aee3f0b5c97518ca712b9904e41197977f1 | tar -x -C "$archive"
cp "$archive/.env.example" "$archive/.env"
make -C "$archive" tests ARGS='core/dbadmin/tests app/agent/tests/test_column_retirement.py app/dataset/tests/test_upgrade.py app/dataset/tests/test_schema_removal.py app/share/tests/test_upgrade.py app/document/tests/test_independence_upgrade.py app/document/tests/test_typed_document_upgrade.py app/document/tests/test_migration_preservation.py app/document/tests/test_format_migration.py app/goal/tests/test_content_upgrade.py app/goal/tests/test_review_retirement.py app/skill/tests/test_learning_upgrade.py app/memory/tests/test_managed_files.py app/llm/tests/test_dbadmin.py app/process/tests/test_bpmn_multi_instance.py app/services/tests/test_naming_migration.py'
```
