#!/bin/sh
# fetch.sh <folder>: waits up to 170 s for the last run of the bench branch and downloads its results.
cd "$(dirname "$0")"
run() { gh run view "$id" -R jfarmer/raphael-rs "$@"; }
id=$(gh run list -R jfarmer/raphael-rs -b bench/unused-contour-plans -L 1 --json databaseId --jq '.[0].databaseId')
i=0
until [ "$(run --json status --jq .status)" = completed ] || [ $((i=i+1)) -gt 8 ]; do sleep 18; done
run --json status,conclusion,headSha
run --json jobs --jq '.jobs[]|select(.conclusion!="success")|[.name,.status,.conclusion]|@tsv'
run --log-failed 2>/dev/null | grep -E "error|-->|DIFFERENT|panicked" | head -20
rm -rf "results/$1"; mkdir -p "results/$1"
gh run download "$id" -R jfarmer/raphael-rs -D "results/$1"
