-- The routing of language model providers (ADR 0060): one document.
CREATE TABLE routing (
    id       INTEGER PRIMARY KEY CHECK (id = 1),
    document TEXT NOT NULL
);
