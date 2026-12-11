#!/usr/bin/env bash
# Copies the public part of the launcher into the GitHub checkout, scans it for secrets and pushes.
# Without --yes it only shows what would change.
#   scripts/sync-github.sh "Commit message" [--yes]
#   scripts/sync-github.sh --import     # bring pull requests merged on GitHub into this tree first
# The sync overwrites the public tree, so it refuses to run while GitHub has commits that are not here yet.
set -euo pipefail
MESSAGE="${1:?usage: sync-github.sh \"commit message\" [--yes] | --import}"
YES=0; [ "${2:-}" = "--yes" ] && YES=1
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PUBLIC="${GEFFENIUSE_PUBLIC:-$HOME/ssd/geffeniuse-launcher-public}"
REPO="https://github.com/deldown/geffeniuse-launcher.git"
SYNCED="$ROOT/.github-synced"

PUBLISHED=(crates src-tauri ui installer scripts tests assets .github Cargo.toml Cargo.lock LICENSE SECURITY.md
  THIRD-PARTY-LICENSES.md README.md CONTRIBUTING.md .gitignore)

[ -d "$PUBLIC/.git" ] || git clone -q "$REPO" "$PUBLIC"
[ "$(git -C "$PUBLIC" remote get-url origin)" = "$REPO" ] || { echo "blocked: $PUBLIC is not a clone of $REPO" >&2; exit 1; }
[ "$(git -C "$PUBLIC" branch --show-current)" = main ] || { echo "blocked: $PUBLIC is not on main" >&2; exit 1; }
[ -z "$(git -C "$PUBLIC" status --porcelain)" ] || { echo "blocked: $PUBLIC has local changes, clean it first" >&2; exit 1; }
git -C "$PUBLIC" pull -q --ff-only
HEAD_NOW="$(git -C "$PUBLIC" rev-parse HEAD)"
LAST="$(cat "$SYNCED" 2>/dev/null || true)"
if [ -z "$LAST" ]; then
  echo "no $SYNCED yet: run once with the GitHub state you know is already here:" >&2
  echo "  echo $HEAD_NOW > $SYNCED" >&2; exit 1
fi
git -C "$PUBLIC" merge-base --is-ancestor "$LAST" "$HEAD_NOW" || { echo "blocked: $LAST is not in the history of GitHub main (force-push?)" >&2; exit 1; }

if [ "$MESSAGE" = "--import" ]; then
  [ "$LAST" != "$HEAD_NOW" ] || { echo "nothing to import"; exit 0; }
  git -C "$PUBLIC" log --oneline "$LAST..$HEAD_NOW"
  PATCH="$(mktemp)"; trap 'rm -f "$PATCH"' EXIT
  git -C "$PUBLIC" diff --no-renames --binary "$LAST" "$HEAD_NOW" > "$PATCH"
  # Only files the sync publishes may come back; anything else would be a surprise in the private tree.
  while IFS= read -r -d '' f; do
    top="${f%%/*}"; ok=0
    for p in "${PUBLISHED[@]}"; do [ "$top" = "$p" ] && ok=1; done
    [ "$ok" = 1 ] || { echo "blocked: import touches $f, which is not published" >&2; exit 1; }
  done < <(git -C "$PUBLIC" diff --no-renames --name-only -z "$LAST" "$HEAD_NOW")
  cd "$ROOT"
  git apply --check --binary "$PATCH" || { echo "blocked: the GitHub changes do not apply cleanly here, merge them by hand" >&2; exit 1; }
  BACKUP="$ROOT/target/import-backup-$(date +%Y%m%d-%H%M%S).tgz"; mkdir -p "$ROOT/target"
  EXISTING="$(mktemp)"; trap 'rm -f "$PATCH" "$EXISTING"' EXIT
  while IFS= read -r -d '' f; do if [ -e "$f" ] || [ -L "$f" ]; then printf '%s\0' "$f"; fi; done \
    < <(git -C "$PUBLIC" diff --no-renames --name-only -z "$LAST" "$HEAD_NOW") > "$EXISTING"
  tar czf "$BACKUP" --null -T "$EXISTING" || { echo "blocked: could not back up the files the import changes" >&2; exit 1; }
  tar tzf "$BACKUP" > /dev/null || { echo "blocked: backup $BACKUP is not readable" >&2; exit 1; }
  git apply --binary "$PATCH"
  echo "$HEAD_NOW" > "$SYNCED"
  echo "imported (previous versions of the touched files: $BACKUP). Run the tests, then sync as usual."; exit 0
fi
if [ "$LAST" != "$HEAD_NOW" ]; then
  echo "blocked: GitHub has commits that are not in this tree yet (merged pull requests?):" >&2
  git -C "$PUBLIC" log --oneline "$LAST..$HEAD_NOW" >&2
  echo "run scripts/sync-github.sh --import first" >&2; exit 1
fi

# From here on the mirror is changed; put it back on any failure or interruption that does not end in a push.
restore() { git -C "$PUBLIC" reset -q --hard "$HEAD_NOW"; git -C "$PUBLIC" clean -qfd; }
PUSHED=0
trap '[ "$PUSHED" = 1 ] || restore' EXIT
trap 'exit 130' INT TERM

cd "$ROOT"
rsync -a --delete --exclude .git --exclude target --exclude 'installer/payload/*' --exclude 'ui/art/ver-*.webp' \
  --exclude '*.log' --exclude 'static_analysis_codeql_*' --exclude 'src-tauri/gen' \
  "${PUBLISHED[@]}" "$PUBLIC/"
mkdir -p "$PUBLIC/installer/payload"

cd "$PUBLIC"
git add -A
if git diff --cached --quiet; then echo "nothing to publish"; exit 0; fi
git diff --cached --stat | tail -15

if git diff --cached -U0 | grep -nE '^\+.*(/home/[a-z]|BEGIN [A-Z ]*PRIVATE KEY|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9]{20,})'; then
  echo "blocked: private path or key material in the change" >&2; restore; exit 1
fi
# Discord application ids are public by design; the only hit is a made-up id in a test.
FOUND="$(semgrep scan --config=p/secrets --config=p/gitleaks --metrics=off --disable-version-check \
  --exclude-rule generic.secrets.gitleaks.discord-client-id.discord-client-id --json . 2>/dev/null \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print(len(d["results"])+len(d["errors"]))')"
if [ "$FOUND" != 0 ]; then echo "blocked: semgrep secret scan reports $FOUND findings or errors" >&2; restore; exit 1; fi
echo "secret scan: clean"

if [ "$YES" != 1 ]; then restore; echo "dry run: nothing committed. Add --yes to push."; exit 0; fi
git -c user.name=deldown -c user.email=161086438+deldown@users.noreply.github.com commit -q -m "$MESSAGE"
git push -q origin main
PUSHED=1
git rev-parse HEAD > "$SYNCED"
echo "pushed $(git rev-parse --short HEAD) to $REPO"
