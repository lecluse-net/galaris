# 0326 — BPMN model schema validation

Process imports validate the main BPMN XML and reachable, supplied BPMN
imports against the official BPMN 2.0.2 schema. Its validation, create, and update
operations use the same check. They preserve the submitted XML and apply the
existing semantic rules for declarations, references, and collaborations.

The executable graph serializer uses the same schema check. Structured
updates to graphs and collaborations validate the complete
XML before storing a new revision. Historical XML with a schema error can be downloaded and repaired before import.

The backend build downloads the five normative schemas from the OMG and
verifies their SHA-256 hashes before including them in the image. Validation
uses the local copies and ignores schema hints in submitted documents. Import
locations identify caller-supplied files. They can be relative paths or URIs.

Historical revisions retain their downloadable XML. Restoring a revision
requires an executable process.
Direct execution imports validate the whole document before compiling the
selected process. Starting a saved revision continues to use its executable
profile, including historical documents that compile.

[BPMN 2.0.2 normative schemas](https://www.omg.org/spec/BPMN/2.0.2)
