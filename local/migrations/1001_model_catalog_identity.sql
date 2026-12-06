-- Match the scoped inventory key used by provider catalog reconciliation.
CREATE UNIQUE INDEX tenant_models_scoped_serving_identity
    ON tenant_models(organization_id,(model_configuration->>'provider'),(model_configuration->>'model'),connection_ref);
