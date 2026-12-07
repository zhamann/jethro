CREATE TABLE folders (
  id INTEGER PRIMARY KEY,
  path TEXT NOT NULL UNIQUE
    CONSTRAINT "A jobs folder is an absolute path." CHECK (substr(path, 1, 1) = '/'),
  added_at TEXT NOT NULL
) STRICT;

CREATE TABLE jobs (
  id INTEGER PRIMARY KEY,
  job TEXT NOT NULL UNIQUE,
  live INTEGER NOT NULL DEFAULT 0
    CONSTRAINT "Live is true or false." CHECK (live IN (0, 1)),
  live_since TEXT,
  schedule TEXT,
  schedule_since TEXT,
  CONSTRAINT "A live job knows when it went live." CHECK (live = 0 OR live_since IS NOT NULL)
) STRICT;

CREATE TABLE runs (
  id INTEGER PRIMARY KEY,
  job TEXT NOT NULL,
  slot TEXT,
  state TEXT NOT NULL
    CONSTRAINT "A run is queued, running or finished." CHECK (state IN ('queued', 'running', 'finished')),
  app TEXT NOT NULL
    CONSTRAINT "A run's app is claude, codex, script or external." CHECK (app IN ('claude', 'codex', 'script', 'external')),
  model TEXT,
  live INTEGER NOT NULL
    CONSTRAINT "Live is true or false." CHECK (live IN (0, 1)),
  folder TEXT NOT NULL,
  job_sha256 TEXT NOT NULL,
  queued_at TEXT NOT NULL,
  started_at TEXT,
  finished_at TEXT,
  exit_code INTEGER,
  usage TEXT
    CONSTRAINT "Usage is JSON." CHECK (usage IS NULL OR json_valid(usage)),
  log TEXT,
  status TEXT
    CONSTRAINT "A result is ok, no_change, waiting, needs_you or failed." CHECK (
      status IS NULL OR status IN ('ok', 'no_change', 'waiting', 'needs_you', 'failed')
    ),
  summary TEXT
    CONSTRAINT "A summary is one line of 1 to 500 characters." CHECK (
      summary IS NULL OR (length(trim(summary)) BETWEEN 1 AND 500 AND instr(summary, char(10)) = 0)
    ),
  outputs TEXT NOT NULL DEFAULT '[]'
    CONSTRAINT "Outputs are a JSON list." CHECK (json_valid(outputs) AND json_type(outputs) = 'array'),
  recorded_at TEXT,
  CONSTRAINT "A run's result comes with a summary." CHECK ((status IS NULL) = (summary IS NULL)),
  CONSTRAINT "That scheduled time has already run." UNIQUE (job, slot)
) STRICT;

CREATE INDEX runs_by_job ON runs (job, id);
CREATE INDEX runs_by_state ON runs (state);

CREATE TABLE prompts (
  id INTEGER PRIMARY KEY,
  run_id INTEGER NOT NULL UNIQUE REFERENCES runs (id) ON DELETE CASCADE,
  text TEXT NOT NULL
) STRICT;

CREATE TABLE asks (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  job TEXT NOT NULL,
  run_id INTEGER REFERENCES runs (id) ON DELETE SET NULL,
  title TEXT NOT NULL
    CONSTRAINT "An ask needs a title of at most 300 characters." CHECK (length(trim(title)) BETWEEN 1 AND 300),
  detail TEXT NOT NULL DEFAULT '',
  action TEXT
    CONSTRAINT "An ask's action is JSON." CHECK (action IS NULL OR json_valid(action)),
  state TEXT NOT NULL DEFAULT 'open'
    CONSTRAINT "An ask is open, approved, denied, closed or failed." CHECK (
      state IN ('open', 'approved', 'denied', 'closed', 'failed')
    ),
  outcome TEXT,
  asked_at TEXT NOT NULL,
  settled_at TEXT,
  CONSTRAINT "A settled ask knows when." CHECK ((state = 'open') = (settled_at IS NULL))
) STRICT;

CREATE UNIQUE INDEX asks_open_once ON asks (job, title) WHERE state = 'open';

CREATE TABLE reviews (
  id INTEGER PRIMARY KEY,
  run_id INTEGER NOT NULL REFERENCES runs (id) ON DELETE CASCADE,
  file TEXT NOT NULL,
  sha256 TEXT NOT NULL,
  fixed_sha256 TEXT,
  app TEXT NOT NULL
    CONSTRAINT "A reviewer is claude or codex." CHECK (app IN ('claude', 'codex')),
  decision TEXT NOT NULL
    CONSTRAINT "A decision is JSON." CHECK (json_valid(decision)),
  usage TEXT
    CONSTRAINT "Usage is JSON." CHECK (usage IS NULL OR json_valid(usage)),
  at TEXT NOT NULL
) STRICT;

CREATE INDEX reviews_by_run ON reviews (run_id, file);

CREATE TABLE beats (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  at TEXT NOT NULL
) STRICT;

CREATE TABLE reports (
  id INTEGER PRIMARY KEY,
  at TEXT NOT NULL,
  body TEXT NOT NULL
    CONSTRAINT "A report is JSON." CHECK (json_valid(body))
) STRICT;

CREATE TABLE sandbox_failures (
  id INTEGER PRIMARY KEY,
  run_id INTEGER REFERENCES runs (id) ON DELETE SET NULL,
  job TEXT,
  at TEXT NOT NULL,
  detail TEXT NOT NULL
) STRICT;

CREATE TABLE activity (
  id INTEGER PRIMARY KEY,
  at TEXT NOT NULL,
  table_name TEXT NOT NULL,
  row_id INTEGER,
  action TEXT NOT NULL,
  before TEXT,
  after TEXT
) STRICT;
