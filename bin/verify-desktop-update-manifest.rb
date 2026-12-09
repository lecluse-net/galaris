# frozen_string_literal: true

require 'digest'
require 'psych'

# Psych silently accepts duplicate keys and reads only the first document.
# Reject structures that the client's YAML parser would reject.
def unique_mapping_keys?(node)
  children = node.children || []
  if node.is_a?(Psych::Nodes::Mapping)
    keys = children.each_slice(2).map(&:first)
    return false unless keys.all? { |key| key.is_a?(Psych::Nodes::Scalar) }
    return false unless keys.map(&:value).uniq.size == keys.size
  end
  children.all? { |child| unique_mapping_keys?(child) }
end

manifest_path, version, primary, *other_assets = ARGV
abort 'Expected MANIFEST VERSION PRIMARY [OTHER_ASSET ...]' unless primary

begin
  yaml = File.read(manifest_path, encoding: 'UTF-8')
  stream = Psych.parse_stream(yaml)
  raise 'expected one document with unique mapping keys' unless stream.children.size == 1 && unique_mapping_keys?(stream)

  manifest = Psych.safe_load(yaml)
  raise 'version does not match the release' unless manifest.is_a?(Hash) && manifest['version'] == version

  expected = [primary, *other_assets].to_h do |name|
    [name, [File.size(name), Digest::SHA512.file(name).base64digest]]
  end
  files = manifest['files']
  unless files.is_a?(Array) && files.size == expected.size && files.all? { |file| file.is_a?(Hash) } &&
         files.to_h { |file| [file['url'], [file['size'], file['sha512']]] }.eql?(expected)
    raise 'file list, sizes or SHA-512 digests do not match the qualified installers'
  end
  unless manifest['path'] == primary && manifest['sha512'] == expected.fetch(primary).last
    raise 'top-level path or SHA-512 digest does not match the primary installer'
  end
rescue StandardError => e
  abort "::error::Invalid Desktop update manifest #{manifest_path}: #{e.message}"
end
