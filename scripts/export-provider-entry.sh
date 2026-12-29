#!/usr/bin/env sh
set -eu

PROVIDER=""
DEST=""
MODE="copy"
PROJECT_NAME=""
BRANCH_SLUG="provider-task"
BASE_REF="origin/main"

while [ "$#" -gt 0 ]; do
  case "$1" in
    --provider) PROVIDER="$2"; shift 2 ;;
    --dest) DEST="$2"; shift 2 ;;
    --mode) MODE="$2"; shift 2 ;;
    --project-name) PROJECT_NAME="$2"; shift 2 ;;
    --slug) BRANCH_SLUG="$2"; shift 2 ;;
    --base) BASE_REF="$2"; shift 2 ;;
    *) echo "Unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$PROVIDER" ] || [ -z "$DEST" ]; then
  echo "Usage: $0 --provider <claude|codex|antigravity> --dest <dir> [--mode copy|worktree] [--project-name <name>] [--slug <slug>] [--base <ref>]" >&2
  exit 2
fi

case "$PROVIDER" in
  claude) PREFIX="claude" ;;
  codex) PREFIX="codex" ;;
  antigravity) PREFIX="agy" ;;
  *) echo "Invalid provider: $PROVIDER" >&2; exit 2 ;;
esac

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
KIT_DIR="$REPO_ROOT/providers/$PROVIDER"

if [ ! -d "$KIT_DIR" ]; then
  echo "Provider kit not found: $KIT_DIR" >&2
  exit 1
fi

if [ "$MODE" = "copy" ]; then
  mkdir -p "$DEST/providers" "$DEST/scripts"
  cp -R "$KIT_DIR"/. "$DEST/"
  cp "$REPO_ROOT/providers/ownership.json" "$DEST/providers/ownership.json"
  cp "$REPO_ROOT/scripts/check-provider-scope.py" "$DEST/scripts/check-provider-scope.py"

  if [ -n "$PROJECT_NAME" ]; then
    PROJECT_NAME_ENV="$PROJECT_NAME" DEST_ENV="$DEST" python3 - <<'PY'
import os
from pathlib import Path

dest = Path(os.environ["DEST_ENV"])
name = os.environ["PROJECT_NAME_ENV"]
for path in dest.rglob("*"):
    if not path.is_file() or path.name == "ownership.json":
        continue
    if path.suffix in {".md", ".toml", ".json"}:
        raw = path.read_text(encoding="utf-8")
        updated = raw.replace("PlayPilot", name)
        if updated != raw:
            path.write_text(updated, encoding="utf-8")
PY
  fi

  echo "Copied '$PROVIDER' entry kit into: $DEST"
  echo "  Included: providers/$PROVIDER/*, providers/ownership.json, scripts/check-provider-scope.py"
elif [ "$MODE" = "worktree" ]; then
  BRANCH="$PREFIX/feat/$BRANCH_SLUG"
  git -C "$REPO_ROOT" worktree add -b "$BRANCH" "$DEST" "$BASE_REF"
  echo "Created isolated worktree for '$PROVIDER' at: $DEST"
  echo "  Branch: $BRANCH (base: $BASE_REF)"
else
  echo "Invalid mode: $MODE (expected copy or worktree)" >&2
  exit 2
fi

case "$PROVIDER" in
  claude) echo "Next: cd '$DEST' && claude" ;;
  codex) echo "Next: cd '$DEST' && codex" ;;
  antigravity) echo "Next: open '$DEST' in Antigravity" ;;
esac
