#!/usr/bin/env bash
# Only run after the selected tests passed, in their disposable container.
set -euo pipefail
llvm="$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin"
work=${TMPDIR:?}
"$llvm/llvm-profdata" merge --sparse --failure-mode=any "$work"/rust-*.profraw -o "$work/tests.profdata"
export_args=(export --format=lcov --skip-branches --skip-functions)
"$llvm/llvm-cov" "${export_args[@]}" /build/rust-tests --instr-profile="$work/tests.profdata" > "$work/tests.lcov"
"$llvm/llvm-cov" "${export_args[@]}" /build/coverage-server --empty-profile > "$work/server.lcov"
awk -f /build/coverage-lines.awk "$work/tests.lcov" "$work/server.lcov" > "$work/lines.lcov"
awk -F '[:/]' '
    /^SF:/ { domain = ($3 ~ /\.rs$/ ? "server" : $3 "." $4); sub(/\.rs$/, "", domain) }
    /^LF:/ { total[domain] += $2; lines += $2 }
    /^LH:/ { hits[domain] += $2; executed += $2 }
    END {
        for (domain in total) print domain, hits[domain] + 0, total[domain]
        print "TOTAL", executed, lines
    }' "$work/lines.lcov" | LC_ALL=C sort |
    awk -v scope="$1" 'BEGIN { print "scope,domain,covered_lines,executable_lines,percent" }
        $3 > 0 { printf "%s,%s,%d,%d,%.2f\n", scope, $1, $2, $3, 100 * $2 / $3 }' > "$work/domains.csv"
cp "$work/lines.lcov" "$work/domains.csv" /reports/
head -2 "$work/domains.csv"
