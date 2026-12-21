# Shared helpers for git hooks. Sourced, not executed.

# This machine's nightly toolchain is incomplete: pin hooks to stable when
# rustup is available.
if command -v rustup >/dev/null 2>&1; then
  cargo() { rustup run stable cargo "$@"; }
fi

step() {
  local name="$1"; shift
  local start=$SECONDS
  printf '→ %s… ' "$name" >&2
  if output="$("$@" 2>&1)"; then
    printf 'ok (%ss)\n' "$((SECONDS - start))" >&2
  else
    printf 'FAILED\n\n%s\n\n' "$output" >&2
    printf 'Bypass in an emergency with --no-verify.\n' >&2
    exit 1
  fi
}
