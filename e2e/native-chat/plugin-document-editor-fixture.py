"""An editable sibling of the frozen, read-only qualification plugin."""

from hashlib import sha256
from io import BytesIO
import json
from zipfile import ZipFile, ZipInfo


CODE = "fixture.editable-document"
EDITOR = b'''export function createFormat({ vue }) {
  return {
    editor: vue.defineComponent({ props: ['source'], setup(props) {
      const value = vue.ref(''); const message = vue.ref(''); const ready = vue.ref(false)
      const saving = vue.ref(false)
      let saveController
      vue.onBeforeUnmount(() => saveController?.abort())
      vue.watch(() => props.source, async (source, previous, cleanup) => {
        ready.value = false
        if (!source) return
        const controller = new AbortController()
        cleanup(() => controller.abort())
        try {
          const blob = await source.load(controller.signal)
          const loaded = await blob.text()
          if (!controller.signal.aborted) { value.value = loaded; ready.value = true }
        } catch { if (!controller.signal.aborted) message.value = 'Unable to load qualification source' }
      }, { immediate: true })
      async function save() {
        const source = props.source
        if (!ready.value || !source || source.readonly || saving.value) return
        saveController = new AbortController()
        saving.value = true
        message.value = ''
        try {
          await source.save(new Blob([value.value], { type: 'application/x-revision-editor' }),
                            source.revision, saveController.signal)
          message.value = 'Qualification source saved'
        } catch { if (!saveController.signal.aborted) message.value = 'Unable to save qualification source' }
        finally { saving.value = false }
      }
      return () => vue.h('div', [
        vue.h('textarea', { 'aria-label': 'Qualification source', value: value.value,
          readonly: !ready.value || saving.value || props.source?.readonly,
          onInput: event => { value.value = event.target.value } }),
        vue.h('button', { type: 'button', onClick: save,
          disabled: !ready.value || saving.value || props.source?.readonly }, 'Save qualification source'),
        vue.h('p', { role: 'status' }, message.value),
      ])
    }}),
    snapshot: async () => '<p>Qualification snapshot</p>',
  }
}
'''


def editable_archive(fixture):
    with ZipFile(BytesIO(fixture["_fixture"]("1.0.0"))) as original:
        manifest = json.loads(original.read("manifest.json"))
        original_code = manifest["code"]
        backend = original.read(f"backend/{original_code}.wasm")
        initial = original.read(f"backend/{original_code}.bin")
    label = {"en": "Editable qualification note", "fr": "Note de qualification éditable"}
    manifest.update(code=CODE, label=label, description=label)
    manifest["contributions"][0].update(code=CODE, label=label, frontend_sha256=sha256(EDITOR).hexdigest())
    payload = json.dumps(manifest, sort_keys=True, ensure_ascii=True, separators=(",", ":")).encode()
    target = BytesIO()
    with ZipFile(target, "w") as archive:
        for name, value in (("manifest.json", payload), ("manifest.sig", fixture["_KEY"].sign(payload)),
                            (f"backend/{CODE}.wasm", backend), (f"backend/{CODE}.bin", initial),
                            (f"frontend/{CODE}.mjs", EDITOR)):
            archive.writestr(ZipInfo(name), value)
    result = target.getvalue()
    return result, {"code": CODE, "version": manifest["version"], "label": label["en"],
                    "digest": sha256(result).hexdigest(), "codec_sha256": sha256(backend).hexdigest(),
                    "frontend_sha256": sha256(EDITOR).hexdigest(), "initial_sha256": sha256(initial).hexdigest()}
