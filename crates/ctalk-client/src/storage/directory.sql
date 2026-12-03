CREATE TABLE directory_cache (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    etag TEXT NOT NULL,
    snapshot TEXT NOT NULL
);
