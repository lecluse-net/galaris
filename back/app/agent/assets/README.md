# Bundled Galaris avatar

`galaris.jpg` is an unchanged copy of the dedicated assistant portrait in
`resources/avatar.jpg`. It is bundled with the backend so initial agent creation
works without a frontend request, network access, or an image provider. Creation
uses the same JPEG normalization and 500 × 500 size limit as avatar uploads.

`galaris-avatar.jpg` is the stored-size derivative of that same portrait.
The native signup proposal embeds it together with `../default_seed.json`.
Regenerate both with `scripts/export_default_agent_seed.py` in the backend
development container when the bundled portrait or default grants change.
