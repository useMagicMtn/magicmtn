CREATE TABLE dashboard_credentials (
    digest TEXT PRIMARY KEY,
    purpose TEXT NOT NULL CHECK (purpose IN ('link', 'session')),
    expires_at INTEGER NOT NULL
);
