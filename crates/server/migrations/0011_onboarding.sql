-- The GitHub App that was connected in the panel. One from the environment is not stored.
CREATE TABLE github_app (
    is_only boolean PRIMARY KEY DEFAULT true CHECK (is_only),
    client_id text NOT NULL,
    slug text NOT NULL,
    name text NOT NULL,
    -- Missing when the App belongs to an enterprise.
    owner text,
    owned_by_organization boolean NOT NULL,
    -- Both encrypted with a key derived from KNIGHTSABER_SECRET_KEY.
    private_key bytea NOT NULL,
    webhook_secret bytea NOT NULL,
    connected_at timestamptz NOT NULL DEFAULT now(),
    -- Until the App is found on a repository, what is known about repositories is left alone.
    waits_for_install boolean NOT NULL DEFAULT true
);

-- Accounts that were allowed in the panel, in lower case. ALLOWED_ACCOUNTS adds others.
CREATE TABLE allowed_accounts (
    name text PRIMARY KEY,
    allowed_at timestamptz NOT NULL DEFAULT now()
);

-- How far the first setup is.
CREATE TABLE server_setup (
    is_only boolean PRIMARY KEY DEFAULT true CHECK (is_only),
    -- Where GitHub reaches this server.
    address text,
    finished_at timestamptz,
    -- When GitHub last sent something with a valid signature, and for which App.
    last_event_at timestamptz,
    last_event_app text
);
INSERT INTO server_setup DEFAULT VALUES;

-- An App that someone is creating on GitHub right now.
CREATE TABLE github_app_creations (
    -- Only the hash of the state that travels through the browser.
    state_hash bytea PRIMARY KEY,
    session_hash bytea NOT NULL REFERENCES admin_sessions (token_hash) ON DELETE CASCADE,
    address text NOT NULL,
    -- The App that the new one takes the place of.
    replaces text,
    expires_at timestamptz NOT NULL,
    -- The first code that came back. No other one counts from then on.
    code_hash bytea,
    claimed_at timestamptz,
    finished_at timestamptz
);
CREATE INDEX github_app_creations_session ON github_app_creations (session_hash);
