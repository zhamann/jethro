---
id: weekly-brief
app: claude
schedule: Mon 05:00
late_after: 4h
done_when: this week's brief is in the archive
evidence: file
approval: none
commands: [feeds, publish]
prepare: bin/feeds digest
review: review.md
---
# Weekly brief

## Goal

A short brief on this week's releases in the Lanternfish project, for people who use it and don't follow its changelog.

## Work

Read the posts `prepare` listed and the release notes they link to. Write `brief.md` in your working folder: under 300 words, what changed and who it affects, with a link for each claim.

## Review

Use the `review` tool on `brief.md`. Fix what it finds, and review again until it approves.

## Finish

Run the `publish` command. It records the result. If six reviews haven't approved the brief, record `needs_you` with what's unresolved.

## Limits

Don't publish anything the reviewer hasn't approved.
