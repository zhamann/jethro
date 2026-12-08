---
id: claude-window
app: script
run: jethro ping claude
schedule: daily 00:30
late_after: 1h
done_when: a Claude usage window has started
evidence: none
approval: none
quiet: true
---
# Claude window

Starts a Claude usage window at 00:30, so the one the night's jobs use resets by morning.
