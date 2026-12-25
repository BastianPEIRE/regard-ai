CREATE TABLE analyses (
  id                INTEGER PRIMARY KEY AUTOINCREMENT,  -- = refs/regardcode/<id>
  created_at        TEXT NOT NULL,     -- UTC, RFC 3339
  tool_version      TEXT NOT NULL,     -- version de regardcode
  extractor_version INTEGER NOT NULL,
  project_version   TEXT,              -- "version" de package.json
  worktree          TEXT NOT NULL,     -- '' = principal, sinon son nom
  head_commit       TEXT,              -- NULL si aucun commit
  snapshot_commit   TEXT NOT NULL,
  snapshot_tree     TEXT NOT NULL,
  agent             TEXT,
  session           TEXT,
  fallow_version    TEXT,
  fallow_status     TEXT NOT NULL
    CHECK (fallow_status IN ('ok', 'degraded', 'unavailable', 'error')),
  fallow_message    TEXT
) STRICT;
CREATE INDEX idx_analyses_worktree ON analyses(worktree, id);

-- Contenu analysé, partagé entre les analyses.
CREATE TABLE file_versions (
  id                INTEGER PRIMARY KEY,
  path              TEXT NOT NULL,     -- relatif à la racine du dépôt
  blob_oid          TEXT NOT NULL,
  extractor_version INTEGER NOT NULL,
  UNIQUE (path, blob_oid, extractor_version)
) STRICT;

CREATE TABLE symbols (
  id              INTEGER PRIMARY KEY,
  file_version_id INTEGER NOT NULL REFERENCES file_versions(id) ON DELETE CASCADE,
  parent_id       INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
  kind            TEXT NOT NULL CHECK (kind IN ('class', 'function', 'method', 'constant')),
  qualified_name  TEXT NOT NULL,       -- ex. UserService.save
  ordinal         INTEGER NOT NULL DEFAULT 0,  -- départage les homonymes
  start_line      INTEGER NOT NULL,
  end_line        INTEGER NOT NULL,
  signature_hash  TEXT NOT NULL,
  body_hash       TEXT NOT NULL,       -- corps complet
  own_hash        TEXT NOT NULL,       -- corps sans les symboles enfants
  UNIQUE (file_version_id, kind, qualified_name, ordinal)
) STRICT;
CREATE INDEX idx_symbols_parent ON symbols(parent_id);

-- État du projet à chaque analyse.
CREATE TABLE analysis_files (
  analysis_id     INTEGER NOT NULL REFERENCES analyses(id) ON DELETE CASCADE,
  path            TEXT NOT NULL,
  blob_oid        TEXT NOT NULL,       -- contenu réel du snapshot
  file_version_id INTEGER REFERENCES file_versions(id),  -- dernier état valide
  parse_error     TEXT,
  PRIMARY KEY (analysis_id, path)
) STRICT, WITHOUT ROWID;
CREATE INDEX idx_analysis_files_version ON analysis_files(file_version_id);

CREATE TABLE dead_code (
  analysis_id INTEGER NOT NULL REFERENCES analyses(id) ON DELETE CASCADE,
  finding_id  TEXT NOT NULL,
  rule        TEXT NOT NULL,           -- unused-file, unused-export…
  path        TEXT NOT NULL,
  name        TEXT,
  line        INTEGER,
  details     TEXT NOT NULL,           -- JSON brut de Fallow
  PRIMARY KEY (analysis_id, finding_id)
) STRICT, WITHOUT ROWID;
