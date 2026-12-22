# Frontend controls

- Place table row actions in the rightmost column as flat, borderless icon buttons with
  accessible labels. When a row opens an editor, keep its edit icon usable with the keyboard.
- Use a single native Quasar `QBtn` style for standard action buttons. Use the default
  filled style with its subtle shadow and a clearly visible edge. Vary only `color` to suit
  the action, including `negative` for delete. Omit `outline`, `flat`, and `unelevated` on
  these buttons. Card-level actions, such as those on agent and service cards, may use the
  lighter `flat`, borderless style. Icon-only controls, including table row actions, retain
  `flat`, no border, and an accessible label. Use `negative` for icon-only delete actions.
  Do not recreate button styling with custom CSS or HTML buttons.
- `mobile` mode means exclusively a viewport width below 1024 CSS px (`$q.screen.lt.md`);
  `desktop` mode starts at 1024 px, regardless of orientation or device type.
- Every modal must close when its backdrop is clicked. Never use `persistent`,
  `no-backdrop-dismiss`, or an equivalent option on a Quasar dialog.
- Open a modal over the page or dialog that triggered it. Keep the underlying view and its
  state mounted so dismissing the modal returns the user to the same context.
- Every modal with buttons at the bottom must group them in a single standard footer.
  Use `<q-card-actions align="right" class="galaris-dialog-actions">` below and outside
  the scrollable `galaris-dialog-body`. Place Cancel before the primary action when both
  are present. Use the shared New event footer spacing shown in the Graphic reference
  and leave footer margins and padding to the shared stylesheet.
- Use a real dialog for every confirmation. Use the shared confirmation dialog or mark a
  custom `q-dialog` with `data-confirmation` and its single primary `q-btn` with
  `data-autofocus`. Focus that action when the dialog opens, including for destructive
  actions. Preserve required input and validation when an action is initially unavailable.
  Enter activates the focused action and Escape dismisses the dialog.
- Every paginated list defaults to 50 items and offers exactly `[10, 20, 50, 100, 500]`.
  For server-side pagination, the API contract must accept 500 items.
