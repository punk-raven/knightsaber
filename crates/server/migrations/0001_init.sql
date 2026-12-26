CREATE TABLE settings (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    data jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TYPE review_status AS ENUM
    ('queued', 'running', 'publishing', 'posted', 'saved', 'skipped', 'closed', 'superseded',
     'failed', 'waiting');

CREATE TABLE reviews (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    installation_id bigint NOT NULL,
    -- Stays the same when a repository is renamed or transferred.
    repo_id bigint NOT NULL,
    repo text NOT NULL,
    number bigint NOT NULL,
    head_sha text NOT NULL,
    -- The branch it is to be merged into, which decides what the pull request shows.
    base_ref text NOT NULL,
    status review_status NOT NULL DEFAULT 'queued',
    attempts integer NOT NULL DEFAULT 0,
    claim integer NOT NULL DEFAULT 0,
    -- Someone with write access asked for it, so it does not matter who opened the pull request.
    approved boolean NOT NULL DEFAULT false,
    available_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    -- The check on GitHub may still show this review as in progress.
    check_open boolean NOT NULL DEFAULT false,
    -- GitHub may or may not have accepted the review.
    posting boolean NOT NULL DEFAULT false,
    -- The finished texts, kept only until they are posted, so that a retry needs no second model call.
    draft jsonb,
    -- What the finder answered in an attempt that failed later. Kept only until the review ends.
    found jsonb,
    -- It is queued for the next day, because the daily spending limit was reached.
    over_limit boolean NOT NULL DEFAULT false,
    -- Everything its calls cost, also those of failed attempts.
    spent_usd double precision NOT NULL DEFAULT 0,
    summary jsonb,
    findings jsonb NOT NULL DEFAULT '[]',
    dropped jsonb NOT NULL DEFAULT '[]',
    -- What the review had to do without.
    notes text[] NOT NULL DEFAULT '{}',
    reviewed_files jsonb NOT NULL DEFAULT '{}',
    gateways text[] NOT NULL DEFAULT '{}',
    -- Several when a backup had to step in for a part of the change.
    finder_models text[] NOT NULL DEFAULT '{}',
    input_tokens bigint NOT NULL DEFAULT 0,
    output_tokens bigint NOT NULL DEFAULT 0,
    cost_usd double precision NOT NULL DEFAULT 0,
    unpriced_calls integer NOT NULL DEFAULT 0,
    error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    UNIQUE (repo_id, number, head_sha, base_ref)
);

CREATE INDEX reviews_queued ON reviews (available_at) WHERE status = 'queued';
CREATE INDEX reviews_leased ON reviews (leased_until) WHERE status IN ('running', 'publishing');
CREATE INDEX reviews_unsettled ON reviews (available_at) WHERE check_open OR posting;

CREATE TABLE summary_comments (
    repo_id bigint NOT NULL,
    number bigint NOT NULL,
    comment_id bigint NOT NULL,
    -- What stands before and after the minor findings, which change without a new review.
    opening text NOT NULL,
    closing text NOT NULL,
    PRIMARY KEY (repo_id, number)
);

-- How far the search for missed pull requests has come.
CREATE TABLE sweeps (
    repo_id bigint PRIMARY KEY,
    installation_id bigint NOT NULL,
    swept_until timestamptz NOT NULL,
    -- False until the first search, which leaves most open pull requests alone.
    searched boolean NOT NULL DEFAULT false
);

CREATE INDEX sweeps_installation ON sweeps (installation_id);

-- Comments that ask for a review. Answered ones stay for a while, so that none counts twice.
CREATE TABLE review_requests (
    comment_id bigint PRIMARY KEY,
    installation_id bigint NOT NULL,
    repo_id bigint NOT NULL,
    repo text NOT NULL,
    number bigint NOT NULL,
    commenter text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    available_at timestamptz NOT NULL DEFAULT now(),
    answered_at timestamptz
);

CREATE INDEX review_requests_open ON review_requests (available_at) WHERE answered_at IS NULL;

-- Days begin at midnight UTC, whatever the time zone of the database is.
CREATE FUNCTION utc_today() RETURNS date LANGUAGE sql STABLE
    RETURN (now() AT TIME ZONE 'UTC')::date;

CREATE TABLE spending (
    day date NOT NULL,
    gateway text NOT NULL,
    model text NOT NULL,
    usd double precision NOT NULL,
    -- The part that the provider did not report.
    estimated_usd double precision NOT NULL,
    PRIMARY KEY (day, gateway, model)
);

-- Model calls that are still running, with the most that each can cost.
CREATE TABLE reservations (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    review_id bigint NOT NULL,
    gateway text NOT NULL,
    model text NOT NULL,
    usd double precision NOT NULL,
    made_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE admin_sessions (
    token_hash bytea PRIMARY KEY,
    expires_at timestamptz NOT NULL
);
