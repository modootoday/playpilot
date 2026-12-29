# Commit hygiene

Keep git history linear, atomic, and reviewable.

## Must

- One concern per commit (Spec, agent assets, OSS/CI, or one crate slice).
- Stage only owned paths; never run blind `git add -A` when unrelated changes exist.
- Use English Conventional Commits (`feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert(<scope>): <summary>`, <= 72 chars).
- Keep zero merge commits inside topic branches; rebase onto `origin/main` with `--force-with-lease=<branch>:<sha>`.

## Must not

- Push `main`, release tags, or foreign branches.
- Stage `.spec.local/`, `.env*`, or secrets.
- Commit Hangul characters in commit messages or tracked files.
