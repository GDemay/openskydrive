#!/bin/bash
# Fails when a commit in BASE..HEAD names Claude or an Anthropic address as its author,
# committer or co-author. Used by .github/workflows/authorship.yml; run it locally with
#   scripts/check-authorship.sh origin/main HEAD
set -euo pipefail

if [ $# -ne 2 ]; then
  echo "usage: $0 BASE HEAD" >&2
  exit 2
fi
base=$1
head=$2

pattern='^(author|committer|co-authored-by): .*(claude|anthropic)'
found=0
for commit in $(git rev-list "$base..$head"); do
  people=$(git log -1 --format='author: %an <%ae>%ncommitter: %cn <%ce>%n%(trailers:key=Co-authored-by,valueonly,separator=%x0A)' "$commit" |
    sed -e '3,$s/^/co-authored-by: /')
  if printf '%s\n' "$people" | grep -i -q -E "$pattern"; then
    found=1
    echo "::error::Commit $(git rev-parse --short "$commit") names an AI tool as an author or co-author:"
    printf '%s\n' "$people" | grep -i -E "$pattern" | sed 's/^/  /'
  fi
done

if [ "$found" -ne 0 ]; then
  echo
  echo "Pull requests here are accepted only from human authors. Remove the Co-authored-by"
  echo "lines that name Claude (git rebase -i, then 'reword' each commit) and push again."
  exit 1
fi
echo "No AI authors or co-authors in $(git rev-list --count "$base..$head") commit(s)."
