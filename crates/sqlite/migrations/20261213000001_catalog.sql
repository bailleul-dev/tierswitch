-- A project's own catalogue entries, laid over the compiled-in catalogue:
-- each one a JSON document.
CREATE TABLE catalog_providers (
    id       TEXT PRIMARY KEY,
    document TEXT NOT NULL
);

CREATE TABLE catalog_models (
    provider TEXT NOT NULL,
    id       TEXT NOT NULL,
    document TEXT NOT NULL,
    PRIMARY KEY (provider, id)
);

CREATE TABLE catalog_embeddings (
    provider TEXT NOT NULL,
    id       TEXT NOT NULL,
    document TEXT NOT NULL,
    PRIMARY KEY (provider, id)
);

-- What a probe of the providers found, one verdict per model: the latest.
CREATE TABLE model_findings (
    provider   TEXT    NOT NULL,
    model      TEXT    NOT NULL,
    verdict    TEXT    NOT NULL, -- JSON
    checked_at INTEGER NOT NULL, -- milliseconds since the epoch
    PRIMARY KEY (provider, model)
);
