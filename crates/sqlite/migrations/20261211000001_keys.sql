-- The providers' keys, several per provider (ADR 0110). The whole file is
-- encrypted by SQLCipher (ADR 0030); no key is written without it.
CREATE TABLE provider_keys (
    provider TEXT NOT NULL,
    -- The first 6 bytes of the key's SHA-256, in hexadecimal.
    id       TEXT NOT NULL,
    secret   TEXT NOT NULL,
    added_at TEXT NOT NULL,
    PRIMARY KEY (provider, id)
);

-- Keys once taken from the environment: a key removed in Réglages is not
-- taken again at the next start.
CREATE TABLE imported_keys (
    id TEXT PRIMARY KEY
);

-- What each key used, to count its quotas (K2); pruned after two days.
CREATE TABLE key_usage (
    at       INTEGER NOT NULL, -- milliseconds since the epoch
    provider TEXT    NOT NULL,
    model    TEXT    NOT NULL,
    key_id   TEXT    NOT NULL,
    tokens   INTEGER NOT NULL
);
CREATE INDEX key_usage_route ON key_usage (provider, key_id, at);

-- Keys, or one of their models, left aside (K3). `model` is '' for the
-- whole key.
CREATE TABLE key_cooldowns (
    provider TEXT    NOT NULL,
    model    TEXT    NOT NULL,
    key_id   TEXT    NOT NULL,
    until    INTEGER NOT NULL, -- milliseconds since the epoch
    reason   TEXT    NOT NULL,
    PRIMARY KEY (provider, model, key_id)
);
