# frozen_string_literal: true

require 'digest'
require 'open3'
require 'psych'
require 'rbconfig'
require 'tmpdir'

verifier = File.expand_path('../../bin/verify-desktop-update-manifest.rb', __dir__)
version = '0.4.1'
nsis = "Galaris-#{version}-x64.exe"
appimage = "Galaris-#{version}-x86_64.AppImage"
deb = "Galaris-#{version}-amd64.deb"

Dir.mktmpdir('desktop-manifest-test-', ENV.fetch('TMPDIR')) do |dir|
  Dir.chdir(dir) do
    [nsis, appimage, deb].each { |name| File.write(name, "Synthetic installer data for #{name}") }
    make_manifest = lambda do |*assets|
      files = assets.map do |name|
        { 'url' => name, 'size' => File.size(name), 'sha512' => Digest::SHA512.file(name).base64digest }
      end
      { 'version' => version, 'files' => files, 'path' => assets.first, 'sha512' => files.first.fetch('sha512') }
    end

    verify = lambda do |label, content, match, *assets|
      File.write('manifest.yml', content.is_a?(String) ? content : Psych.dump(content))
      _, error, status = Open3.capture3(RbConfig.ruby, verifier, 'manifest.yml', version, *assets)
      passed = match ? !status.success? && error.include?(match) : status.success?
      abort "FAIL #{label}: #{error}" unless passed
      puts "PASS #{label}"
    end

    windows = make_manifest.call(nsis)
    linux = make_manifest.call(appimage, deb)
    verify.call('valid NSIS manifest', windows, nil, nsis)
    verify.call('valid AppImage and Debian manifest', linux, nil, appimage, deb)
    verify.call('version-only manifest', { 'version' => version }, 'file list', nsis)
    verify.call('missing Debian entry', linux.merge('files' => linux.fetch('files').take(1)), 'file list', appimage, deb)
    verify.call('incorrect primary path', linux.merge('path' => deb), 'top-level path', appimage, deb)
    verify.call('incorrect top-level digest', windows.merge('sha512' => 'corrupted'), 'top-level path', nsis)
    { 'url' => 'https://example.invalid/synthetic.exe', 'size' => 1, 'sha512' => 'corrupted' }.each do |field, bad|
      changed = windows.fetch('files').first.merge(field => bad)
      verify.call("incorrect installer #{field}", windows.merge('files' => [changed]), 'file list', nsis)
    end
    verify.call('duplicate YAML key', Psych.dump(windows) + "version: #{version}\n", 'unique mapping keys', nsis)
    verify.call('multiple YAML documents', Psych.dump(windows) * 2, 'expected one document', nsis)
    File.write(nsis, 'x' * File.size(nsis))
    verify.call('installer contents changed without a size change', windows, 'file list', nsis)
  end
end
