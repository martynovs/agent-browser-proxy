crap_excludes := "--exclude '**/tests/**'"
crap_threshold := "30"
cov_floor := "90"

cov_setup := '''mkdir -p tmp
if command -v llvm-profdata >/dev/null 2>&1; then
  export LLVM_COV="$(command -v llvm-cov)"
  export LLVM_PROFDATA="$(command -v llvm-profdata)"
fi'''

# List available recipes.
default:
    @just --list

# Run tests with nextest.
[positional-arguments]
test *args:
    cargo nextest run --workspace "$@"

# Lint the workspace (pedantic + strict).
clippy:
    RUSTFLAGS="-D warnings" cargo clippy --workspace --all-targets

# Format all code (run last).
fmt:
    cargo fmt --all

# Check the docs build with no warnings.
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items

# Generate a CRAP report.
crap:
    #!/usr/bin/env bash
    set -euo pipefail
    {{ cov_setup }}
    cargo llvm-cov --workspace --lcov --output-path tmp/lcov.info
    cargo crap --lcov tmp/lcov.info {{ crap_excludes }}

# Gate CRAP against the threshold (no function may exceed crap_threshold).
crap-ci:
    #!/usr/bin/env bash
    set -euo pipefail
    {{ cov_setup }}
    if [ -z "${REUSE_LCOV:-}" ]; then
        cargo llvm-cov --workspace --lcov --output-path tmp/lcov.info
    fi
    cargo crap --lcov tmp/lcov.info {{ crap_excludes }} \
        --format json --output tmp/crap-now.json
    BAD=$(jq --argjson t {{ crap_threshold }} \
        '[.entries[] | select(.crap > $t)] | length' \
        tmp/crap-now.json)
    if [ "$BAD" -gt 0 ]; then
        echo "CRAP gate FAILED: $BAD function(s) over threshold {{ crap_threshold }}"
        jq --argjson t {{ crap_threshold }} \
            '.entries | map(select(.crap > $t)) | sort_by(-.crap) | .[] | {function, file, line, crap, cyclomatic, coverage}' \
            tmp/crap-now.json
        exit 1
    fi
    echo "CRAP gate PASSED: every function ≤{{ crap_threshold }}"

# Check the per-function coverage floor.
coverage:
    #!/usr/bin/env bash
    set -euo pipefail
    {{ cov_setup }}
    if [ -z "${REUSE_LCOV:-}" ]; then
        cargo llvm-cov clean --workspace
        cargo llvm-cov nextest --workspace --profile limits --no-fail-fast --no-report
        cargo llvm-cov report --lcov --output-path tmp/lcov.info >/dev/null
    fi
    cargo crap --lcov tmp/lcov.info {{ crap_excludes }} --format json --output tmp/crap-now.json >/dev/null
    UNDER=$(jq --argjson f {{ cov_floor }} -r '[.entries[]|select(.coverage<$f)]|length' tmp/crap-now.json)
    if [ "$UNDER" -gt 0 ]; then
        echo "Coverage floor FAILED: $UNDER function(s) below {{ cov_floor }}%"
        jq --argjson f {{ cov_floor }} -r '.entries[]|select(.coverage<$f)|"  \(.coverage)%  \(.function)  [\(.file|sub(".*/";""))]"' tmp/crap-now.json | sort -n
        exit 1
    fi
    echo "Coverage floor PASSED: every function ≥{{ cov_floor }}% line coverage"

# Run the full quality gate: clippy, doc, nextest + llvm-cov, CRAP, and ≥90% per-function coverage.
gate:
    #!/usr/bin/env bash
    set -euo pipefail
    {{ cov_setup }}
    just clippy
    just doc
    cargo llvm-cov clean --workspace
    RUSTFLAGS="-D warnings" cargo llvm-cov nextest --workspace --profile limits --no-fail-fast --no-report
    cargo llvm-cov report --lcov --output-path tmp/lcov.info
    REUSE_LCOV=1 just crap-ci
    REUSE_LCOV=1 just coverage

# Build the release binary.
build:
    cargo build --release

# List source files over 30k.
large-files:
    #!/usr/bin/env bash
    set -euo pipefail
    found=$(find src -type f -name '*.rs' -size +30k || true)
    if [ -z "$found" ]; then
        echo "(no source files over 30k)"
    else
        echo "$found" | xargs wc -lc | grep -v ' total$' | sort -rnk2 \
            | awk '{printf "  %6s lines  %7.1f KB  %s\n",$1,$2/1024,$3}'
    fi
