#!/usr/bin/env bash
# Pre-fetch Cargo dependencies (including the private solaris-agent git crate)
# using ephemeral, step-scoped Git configuration, and scrub private git/target
# material before CI caches are saved.
#
# Credentials are NEVER written to ~/.gitconfig or $CARGO_HOME. In public CI
# repositories that also use Swatinem/rust-cache, invoke
# `bash scripts/fetch-cargo-deps.sh --scrub-cache` in a final `if: always()`
# step so the private solaris-agent checkout/db and compiled crate artifacts
# are removed before the post-job cache hook archives $CARGO_HOME and target/.
#
# Auth precedence (fetch mode):
#   1. SOLARIS_AGENT_DEPLOY_KEY — read-only Ed25519 deploy key for
#      LordCasser/solaris-agent (preferred, least-privilege).
#   2. SOLARIS_AGENT_TOKEN — HTTPS token fallback (Fine-grained PAT).
#   3. Neither set — fall back to ambient git auth (local developer machines).
set -euo pipefail

GITHUB_ED25519_HOST_KEY='github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl'
PRIVATE_REPO_HTTPS='https://github.com/LordCasser/solaris-agent.git'
PRIVATE_REPO_SSH='ssh://git@github.com/LordCasser/solaris-agent.git'

normalize_posix_path() {
  local p="$1"
  if command -v cygpath >/dev/null 2>&1; then
    cygpath -u "$p"
  else
    printf '%s' "$p"
  fi
}

shell_quote() {
  local s="$1"
  printf "'%s'" "${s//\'/\'\\\'\'}"
}

if [[ "${1:-}" == "--scrub-cache" ]]; then
  cargo_home="$(normalize_posix_path "${CARGO_HOME:-${HOME}/.cargo}")"
  rm -rf "${cargo_home}/git/db/solaris-agent-"* "${cargo_home}/git/checkouts/solaris-agent-"*
  target_dir="$(normalize_posix_path "${CARGO_TARGET_DIR:-target}")"
  if [[ -d "$target_dir" ]]; then
    find "$target_dir" -maxdepth 5 \
      \( -name '*solaris_agent*' -o -name '*solaris-agent*' \) \
      -prune -exec rm -rf {} + 2>/dev/null || true
  fi
  exit 0
fi

if [[ -n "${SOLARIS_AGENT_DEPLOY_KEY:-}" ]]; then
  tmp_root="$(normalize_posix_path "${RUNNER_TEMP:-/tmp}")"
  umask 077
  key_dir="$(mktemp -d "${tmp_root}/solaris-fetch.XXXXXX")"
  trap 'rm -rf "$key_dir"' EXIT
  chmod 700 "$key_dir"

  key_file="${key_dir}/id_ed25519"
  known_hosts="${key_dir}/known_hosts"
  clean_key="${SOLARIS_AGENT_DEPLOY_KEY//$'\r'/}"
  printf '%s\n' "$clean_key" > "$key_file"
  chmod 600 "$key_file"
  printf '%s\n' "$GITHUB_ED25519_HOST_KEY" > "$known_hosts"
  chmod 600 "$known_hosts"

  # On Windows Git Bash (MSYS2), prefer Git's bundled /usr/bin/ssh so POSIX
  # chmod 600 semantics apply without Windows System32 OpenSSH ACL issues.
  if [[ -x /usr/bin/ssh && "${OS:-}" == "Windows_NT" ]]; then
    ssh_bin="/usr/bin/ssh"
  else
    ssh_bin="ssh"
  fi

  ssh_cmd="$(shell_quote "$ssh_bin") -i $(shell_quote "$key_file") -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o GlobalKnownHostsFile=/dev/null -o UserKnownHostsFile=$(shell_quote "$known_hosts")"

  unset GIT_SSH_COMMAND GIT_SSH
  GIT_CONFIG_COUNT=2 \
  GIT_CONFIG_KEY_0="url.${PRIVATE_REPO_SSH}.insteadOf" \
  GIT_CONFIG_VALUE_0="${PRIVATE_REPO_HTTPS}" \
  GIT_CONFIG_KEY_1="core.sshCommand" \
  GIT_CONFIG_VALUE_1="${ssh_cmd}" \
  CARGO_NET_GIT_FETCH_WITH_CLI=true \
    cargo fetch --locked "$@"
elif [[ -n "${SOLARIS_AGENT_TOKEN:-}" ]]; then
  clean_token="${SOLARIS_AGENT_TOKEN//$'\r'/}"
  basic_b64="$(printf 'x-access-token:%s' "$clean_token" | base64 | tr -d '\r\n')"
  GIT_CONFIG_COUNT=1 \
  GIT_CONFIG_KEY_0="http.${PRIVATE_REPO_HTTPS}.extraHeader" \
  GIT_CONFIG_VALUE_0="AUTHORIZATION: basic ${basic_b64}" \
  CARGO_NET_GIT_FETCH_WITH_CLI=true \
    cargo fetch --locked "$@"
else
  CARGO_NET_GIT_FETCH_WITH_CLI=true \
    cargo fetch --locked "$@"
fi
