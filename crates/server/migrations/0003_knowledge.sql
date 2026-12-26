-- What the dashboard calls a repository. Filled in by the next hourly search.
ALTER TABLE sweeps ADD COLUMN repo text;

CREATE TYPE reading_status AS ENUM ('queued', 'running', 'done', 'partial', 'failed', 'cancelled');

-- One attempt to learn the written rules of a repository.
CREATE TABLE rule_readings (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    installation_id bigint NOT NULL,
    repo_id bigint NOT NULL,
    repo text NOT NULL,
    status reading_status NOT NULL DEFAULT 'queued',
    attempts integer NOT NULL DEFAULT 0,
    claim integer NOT NULL DEFAULT 0,
    available_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    limit_usd double precision NOT NULL,
    -- Everything its calls cost, also those of failed attempts.
    spent_usd double precision NOT NULL DEFAULT 0,
    -- The version of the default branch that all attempts read.
    commit_sha text,
    files text[] NOT NULL DEFAULT '{}',
    -- Paths of rule files that were not read, with the reasons.
    left_out jsonb NOT NULL DEFAULT '[]',
    -- Why it failed, or why its result is only a part.
    error text,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz
);

CREATE UNIQUE INDEX rule_readings_unfinished ON rule_readings (repo_id)
    WHERE status IN ('queued', 'running');
CREATE INDEX rule_readings_repo ON rule_readings (repo_id, id);

-- The rule files as they were last seen.
CREATE TABLE rule_files (
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    path text NOT NULL,
    -- Where its rules apply.
    folder text NOT NULL,
    -- Empty until the first review after a reading has looked it up.
    blob_sha text NOT NULL DEFAULT '',
    PRIMARY KEY (repo_id, path)
);

-- Hashes of the paragraphs that were read, so that a later reading pays only for new ones.
CREATE TABLE rule_blocks (
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    block text NOT NULL,
    PRIMARY KEY (repo_id, block)
);

CREATE TYPE rule_decision AS ENUM ('open', 'in_use', 'not_used');

CREATE TABLE rules (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    -- Of the source text and the rule taken from it.
    fingerprint text NOT NULL,
    claim jsonb NOT NULL,
    -- How the code compares with it. Rules that reviews cannot check have none.
    evidence jsonb,
    decision rule_decision NOT NULL DEFAULT 'open',
    -- Why it is not used, when a person or a change of its text decided that.
    reason text CHECK (reason IN ('unwanted', 'outdated', 'replaced')),
    allowed_files text[] NOT NULL DEFAULT '{}',
    decided_by text,
    decided_at timestamptz,
    -- Its text on the default branch is no longer the confirmed one.
    paused text CHECK (paused IN ('changed', 'missing')),
    -- The reading that last compared it with the code.
    checked_in bigint NOT NULL,
    UNIQUE (repo_id, fingerprint)
);

-- A call is paid for by a review or by a reading.
ALTER TABLE reservations
    ALTER COLUMN review_id DROP NOT NULL,
    ADD COLUMN reading_id bigint,
    ADD CHECK (num_nonnulls(review_id, reading_id) = 1);
