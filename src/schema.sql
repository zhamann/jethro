CREATE TABLE settings (
  id INTEGER PRIMARY KEY
    CONSTRAINT "There is one row of settings." CHECK (id = 1),
  jobs_file TEXT NOT NULL
    CONSTRAINT "The jobs file is an absolute path." CHECK (substr(jobs_file, 1, 1) = '/'),
  every_minutes INTEGER NOT NULL
    CONSTRAINT "The interval divides evenly into an hour." CHECK (every_minutes > 0 AND 60 % every_minutes = 0),
  is_on INTEGER NOT NULL
    CONSTRAINT "The schedule is on or off." CHECK (is_on IN (0, 1)),
  checked_at TEXT NOT NULL,
  on_failure TEXT,
  is_broken INTEGER NOT NULL DEFAULT 0
    CONSTRAINT "The jobs file is broken or it isn't." CHECK (is_broken IN (0, 1))
) STRICT;

CREATE TABLE runs (
  id INTEGER PRIMARY KEY,
  job TEXT NOT NULL,
  due_at TEXT,
  started_at TEXT,
  finished_at TEXT,
  folder TEXT UNIQUE,
  log TEXT,
  result TEXT
    CONSTRAINT "A result is ok or failed." CHECK (result IN ('ok', 'failed')),
  summary TEXT,
  CONSTRAINT "A job runs once for each time it's due." UNIQUE (job, due_at),
  CONSTRAINT "A started run has a folder and a log." CHECK (
    (started_at IS NULL) = (folder IS NULL) AND (started_at IS NULL) = (log IS NULL)
  ),
  CONSTRAINT "A finished run has a result and a summary." CHECK (
    (finished_at IS NULL) = (result IS NULL) AND (finished_at IS NULL) = (summary IS NULL)
  ),
  CONSTRAINT "A run starts before it finishes." CHECK (finished_at IS NULL OR started_at IS NOT NULL)
) STRICT;

CREATE INDEX runs_by_job ON runs (job, id);

CREATE TABLE agents (
  id INTEGER PRIMARY KEY,
  run_id INTEGER NOT NULL REFERENCES runs (id),
  app TEXT NOT NULL
    CONSTRAINT "An agent's app is claude or codex." CHECK (app IN ('claude', 'codex')),
  session TEXT,
  conversation TEXT,
  model TEXT,
  input_tokens INTEGER NOT NULL DEFAULT 0,
  cached_tokens INTEGER NOT NULL DEFAULT 0,
  output_tokens INTEGER NOT NULL DEFAULT 0
) STRICT;

CREATE INDEX agents_by_run ON agents (run_id, id);
