ALTER TABLE workspace_template ADD COLUMN network TEXT NOT NULL DEFAULT '{"internet":"unrestricted"}' CHECK (json_type(network) = 'object');
