CREATE TABLE workspace (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    installation uuid NOT NULL,
    origin text NOT NULL,
    authority text NOT NULL
);
CREATE TABLE principals (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    subject text UNIQUE NOT NULL,
    email text NOT NULL,
    role text NOT NULL CHECK (role IN ('admin','member','viewer')),
    password_hash text,
    enabled boolean NOT NULL DEFAULT true,
    service boolean NOT NULL DEFAULT false
);
CREATE TABLE auth_challenges (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    kind text NOT NULL,
    expires_at timestamptz NOT NULL,
    binding_sha256 text UNIQUE NOT NULL,
    state jsonb NOT NULL,
    user_id uuid REFERENCES principals
);
CREATE TABLE sessions (
    digest text PRIMARY KEY,
    principal uuid REFERENCES principals NOT NULL,
    expires_at timestamptz NOT NULL,
    browser boolean NOT NULL
);
CREATE INDEX sessions_by_user ON sessions(principal);
CREATE INDEX sessions_expiry ON sessions(expires_at);
CREATE INDEX challenges_expiry ON auth_challenges(expires_at);

CREATE TABLE login_attempts (
    bucket text PRIMARY KEY,
    attempts integer NOT NULL,
    expires_at timestamptz NOT NULL
);
