-- Minimal host-owned identity and editor storage for engine integration tests.
-- Revision validation and inventory constraints come from the real engine migrations.
ALTER TABLE harnesses ADD COLUMN created_by text, ADD COLUMN owner_user_id uuid;
CREATE FUNCTION usage_user_from_principal(text) RETURNS uuid LANGUAGE sql AS $$ SELECT NULL::uuid $$;
CREATE TABLE agent_drafts (
    agent_id uuid PRIMARY KEY REFERENCES harnesses(id),
    generation bigint NOT NULL DEFAULT 1,
    document jsonb NOT NULL,
    base_revision_id uuid REFERENCES harness_revisions(id),
    expected_active_revision_id uuid REFERENCES harness_revisions(id),
    updated_by text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE agent_version_specs (
    agent_id uuid NOT NULL REFERENCES harnesses(id),
    revision_id uuid PRIMARY KEY REFERENCES harness_revisions(id),
    document jsonb NOT NULL,
    implementation_kind text NOT NULL,
    adapter text NOT NULL,
    adapter_version text NOT NULL,
    implementation_digest text,
    created_by text NOT NULL
);
CREATE TABLE organization_images (
    repository text NOT NULL,
    digest text NOT NULL,
    status text NOT NULL,
    is_default boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
INSERT INTO organization_images(repository,digest,status,is_default) VALUES('ubuntu','sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','enabled',true);
