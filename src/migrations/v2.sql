-- Schéma 1 vers 2 : ajoute la nature "constant". SQLite ne sait pas modifier une contrainte
-- CHECK, la table est donc recréée. Les clés étrangères doivent être désactivées.
CREATE TABLE symbols_new (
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
INSERT INTO symbols_new (id, file_version_id, parent_id, kind, qualified_name, ordinal, start_line,
                         end_line, signature_hash, body_hash, own_hash)
SELECT id, file_version_id, parent_id, kind, qualified_name, ordinal, start_line,
       end_line, signature_hash, body_hash, own_hash
FROM symbols;
DROP TABLE symbols;
ALTER TABLE symbols_new RENAME TO symbols;
CREATE INDEX idx_symbols_parent ON symbols(parent_id);
