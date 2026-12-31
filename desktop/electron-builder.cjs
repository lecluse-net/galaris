// Builds never publish directly: the guarded release workflow uploads artifacts.
module.exports = {
  appId: 'net.lecluse.galaris',
  productName: 'Galaris',
  directories: { output: 'release' },
  files: ['dist/**/*', '!dist/THIRD-PARTY-NOTICES.txt', 'dist-main/**/*', 'package.json'],
  extraResources: [
    { from: '../front/public/pwa/icon-512.png', to: 'icon.png' },
    { from: '../LICENSE.md', to: 'LICENSE-Galaris.md' },
    { from: 'dist/THIRD-PARTY-NOTICES.txt', to: 'THIRD-PARTY-NOTICES.txt' }
  ],
  asar: true,
  fileAssociations: [{ ext: 'ics', name: 'iCalendar', mimeType: 'text/calendar', role: 'Viewer' }],
  forceCodeSigning: process.env.DESKTOP_REQUIRE_SIGNING === '1',
  artifactName: 'Galaris-${version}-${arch}.${ext}',
  publish: [{ provider: 'github', owner: 'lecluse-net', repo: 'galaris', vPrefixedTagName: false, releaseType: 'release' }],
  win: { target: ['nsis'], icon: '../front/public/pwa/icon-512.png' },
  nsis: { oneClick: false, perMachine: false, allowToChangeInstallationDirectory: true, deleteAppDataOnUninstall: false },
  deb: { recommends: ['libvncserver1', 'libvncclient1', 'libpipewire-0.3-0', 'xdg-desktop-portal'] },
  linux: {
    extraResources: [
      { from: 'dist-native/galaris-wayland', to: 'galaris-wayland' },
      { from: 'dist-native/COPYING', to: 'wayland-source/COPYING' },
      { from: 'native', to: 'wayland-source' }
    ],
    target: ['AppImage', 'deb'],
    category: 'Office',
    maintainer: 'Galaris contributors (https://github.com/lecluse-net/galaris/issues)',
    executableName: 'galaris-desktop',
    syncDesktopName: true,
    icon: '../front/public/pwa/icon-512.png',
    desktop: { entry: { StartupWMClass: 'galaris-desktop' } }
  }
}
