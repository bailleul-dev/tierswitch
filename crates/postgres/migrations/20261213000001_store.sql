-- The routing of language model providers: one document.
CREATE TABLE routing (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    document JSONB   NOT NULL
);

-- The providers' keys, several per provider, kept as they are: protect the
-- database (access, encryption at rest) accordingly.
CREATE TABLE provider_keys (
    provider TEXT NOT NULL,
    -- The first 6 bytes of the key's SHA-256, in hexadecimal.
    id       TEXT NOT NULL,
    secret   TEXT NOT NULL,
    added_at TEXT NOT NULL,
    PRIMARY KEY (provider, id)
);

-- Keys once taken from the configuration: a key removed is not taken again.
CREATE TABLE imported_keys (
    id TEXT PRIMARY KEY
);

-- What each key used, to count its quotas (K2).
CREATE TABLE key_usage (
    at       BIGINT NOT NULL, -- milliseconds since the epoch
    provider TEXT   NOT NULL,
    model    TEXT   NOT NULL,
    key_id   TEXT   NOT NULL,
    tokens   BIGINT NOT NULL
);
CREATE INDEX key_usage_route ON key_usage (provider, key_id, at);

-- Keys, or one of their models, left aside (K3). `model` is '' for the
-- whole key.
CREATE TABLE key_cooldowns (
    provider TEXT   NOT NULL,
    model    TEXT   NOT NULL,
    key_id   TEXT   NOT NULL,
    until    BIGINT NOT NULL, -- milliseconds since the epoch
    reason   TEXT   NOT NULL,
    PRIMARY KEY (provider, model, key_id)
);

-- A project's own catalogue entries, laid over the compiled-in catalogue:
-- each one a JSON document.
CREATE TABLE catalog_providers (
    id       TEXT  PRIMARY KEY,
    document JSONB NOT NULL
);

CREATE TABLE catalog_models (
    provider TEXT  NOT NULL,
    id       TEXT  NOT NULL,
    document JSONB NOT NULL,
    PRIMARY KEY (provider, id)
);

CREATE TABLE catalog_embeddings (
    provider TEXT  NOT NULL,
    id       TEXT  NOT NULL,
    document JSONB NOT NULL,
    PRIMARY KEY (provider, id)
);

-- What a probe of the providers found, one verdict per model: the latest.
CREATE TABLE model_findings (
    provider   TEXT   NOT NULL,
    model      TEXT   NOT NULL,
    verdict    JSONB  NOT NULL,
    checked_at BIGINT NOT NULL, -- milliseconds since the epoch
    PRIMARY KEY (provider, model)
);
