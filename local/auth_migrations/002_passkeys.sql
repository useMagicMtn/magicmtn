CREATE TABLE user_passkeys (
    user_id uuid NOT NULL REFERENCES principals,
    credential_id bytea PRIMARY KEY,
    credential jsonb NOT NULL,
    last_used_at timestamptz
);
