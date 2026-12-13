-- Whether a key is kept sealed (a KeySealer's text) or as it is.
ALTER TABLE provider_keys ADD COLUMN sealed BOOLEAN NOT NULL DEFAULT FALSE;
