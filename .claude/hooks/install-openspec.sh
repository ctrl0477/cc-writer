#!/usr/bin/env bash
# Installs the OpenSpec CLI that the openspec-* skills in .claude/skills call.
# Cloud sessions start from a fresh container, so the global npm install is gone each time.
set -euo pipefail

[ "${CLAUDE_CODE_REMOTE:-}" = "true" ] || exit 0
command -v openspec >/dev/null 2>&1 && exit 0

npm install -g @fission-ai/openspec@latest --no-fund --no-audit >/dev/null 2>&1 \
  || { echo "OpenSpec install failed; run: npm install -g @fission-ai/openspec" >&2; exit 0; }
echo "Installed OpenSpec $(openspec --version)"
