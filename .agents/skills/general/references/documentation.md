# Product documentation and planning

- Follow the [documentation directives](directives.md#documentation). Keep the
  README files, user journeys and [functional catalogue](../../../../docs/en/reference/functional-catalogue.md)
  aligned with shipped capabilities. Give each guide a distinct purpose and link
  to shared explanations. Use English screenshots with synthetic data across locales.
  Product pages describe what is available today. Release changes belong in the
  changelog when explicitly requested.

- Regenerate `docs/fr/architecture/generated/` and `docs/en/architecture/generated/` with
  `make project-context`; do not edit their files by hand.
- After documentation or navigation changes, update the FR/EN user journeys and run
  `make docs-prepare` in development before committing and validation. Commit generated maps
  with their source changes. Use `make docs-update` to propagate these sources to shared search
  in development. In every environment, `make update` consumes prepared documentation without
  regenerating it or running static documentation checks. After startup, it refreshes the active
  backend's index and checks the result before reporting success; do not bypass indexing failures
  by copying files into a container or changing agent permissions.
- Add or update a decision in `_bmad-output/decisions/` when a structural choice changes.
- Keep project planning in [BMAD](../../../../_bmad-output/README.md). Maintain the initiative's
  epic breakdown in `tickets/tickets.toml`, independent proposals in `_bmad-output/backlog/`
  and deferred findings in `_bmad-output/deferred-work.md`. Update each ticket's own status.
  Link published proposals from the initiative once. Set `documentation: true` in the
  frontmatter only for material intended for the product documentation corpus.
- Keep audits in `_bmad-output/audits/`. Use `_bmad-output/regressions.json` as the sole
  regression registry, including when a skill refers to the previous location.
