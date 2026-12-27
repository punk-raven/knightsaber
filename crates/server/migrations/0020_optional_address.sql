-- A server that GitHub cannot reach has no address. It finds pull requests by looking for them.
ALTER TABLE github_app_creations ALTER COLUMN address DROP NOT NULL;
