# Intersect test hits with the line map exported from a non-test build.
# Keep uncovered files, include code compiled only for the server, and never
# add test-only helpers to the denominator. Both inputs use LLVM LCOV format.
# LLVM's LF/LH summaries can count the same source line in several
# functions, e.g. closures. DA records give the per-file physical lines.
BEGIN { FS = "[:,]" }
function incomplete() {
    print "Incomplete line map for " file > "/dev/stderr"
    failed = 1
}
/^SF:/ {
    if (keep) incomplete()
    file = substr($0, 4)
    sub(/^\/build\//, "", file)
    keep = (file ~ /^(app|bridge|core)\/.*\.rs$/ || file ~ /^[^/]+\.rs$/)
    if (keep) {
        source = (FILENAME == ARGV[1])
        if (seen[source, file]++) incomplete()
        previous = lines = covered = found = hit = 0
        if (!source) print "SF:back/" file
    }
    next
}
!keep { next }
$1 == "DA" {
    if ($2 !~ /^[0-9]+$/ || $2 + 0 <= previous || $3 !~ /^[0-9]+$/ || found) incomplete()
    previous = $2 + 0
    lines++
    if (source) {
        if ($3 > 0) {
            hits[file, $2] = $3
            observed++
        }
    } else {
        value = ((file, $2) in hits) ? hits[file, $2] : 0
        print "DA:" $2 "," value
        if (value > 0) covered++
    }
    next
}
$1 == "LF" {
    if ($2 !~ /^[0-9]+$/ || ($2 > 0 && !lines) || found++) incomplete()
    next
}
$1 == "LH" {
    if ($2 !~ /^[0-9]+$/ || hit++) incomplete()
    next
}
/^end_of_record$/ {
    if (!found || !hit) incomplete()
    if (!source) {
        print "LF:" lines
        print "LH:" covered
        print "end_of_record"
        total += lines
    }
    keep = 0
}
END {
    if (keep) incomplete()
    if (failed || !total || !observed) {
        print "Missing or inconsistent Rust coverage data" > "/dev/stderr"
        exit 1
    }
}
