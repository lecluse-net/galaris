import { execFileSync } from 'node:child_process'
import { appendFileSync } from 'node:fs'

if (process.platform === 'linux') {
  execFileSync('sh', ['native/build.sh'], { stdio: 'inherit' })
  appendFileSync('dist/THIRD-PARTY-NOTICES.txt', `
Galaris Wayland helper — GPL-2.0-or-later. See wayland-source for source, build script and license.
This executable dynamically links the system versions of LibVNCServer and LibVNCClient
(https://github.com/LibVNC/libvncserver), PipeWire (https://pipewire.org),
GLib and GdkPixbuf (https://www.gtk.org). See the system packages for their credits and licenses.
`)
}
