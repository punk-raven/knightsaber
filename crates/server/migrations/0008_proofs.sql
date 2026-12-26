CREATE TYPE proof_status AS ENUM
    ('queued', 'starting', 'running', 'judging', 'posting', 'done', 'replaced');

-- One try of a pull request in the real app, the old version against the new one.
CREATE TABLE proofs (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- The comment that asked for it, which counts only once. A proof that a new push started has none.
    comment_id bigint UNIQUE,
    installation_id bigint NOT NULL,
    repo_id bigint NOT NULL,
    repo text NOT NULL,
    number bigint NOT NULL,
    commenter text NOT NULL,
    status proof_status NOT NULL DEFAULT 'queued',
    attempts integer NOT NULL DEFAULT 0,
    claim integer NOT NULL DEFAULT 0,
    available_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    title text NOT NULL DEFAULT '',
    description text NOT NULL DEFAULT '',
    head_sha text NOT NULL DEFAULT '',
    base_sha text NOT NULL DEFAULT '',
    -- The branch and the commit that the workflow and the runner program come from.
    workflow_branch text NOT NULL DEFAULT '',
    workflow_sha text NOT NULL DEFAULT '',
    -- What PROOF.md says about starting the app, what to try, and what came of it.
    app jsonb,
    plan jsonb NOT NULL DEFAULT '{"items": [], "gaps": []}',
    result jsonb,
    ci jsonb,
    -- 1, or 2 when tests that got stuck are tried again with other steps.
    round integer NOT NULL DEFAULT 1,
    runner text NOT NULL DEFAULT '',
    -- The name of the run on GitHub, by which it is found again when the answer to its start is lost.
    run_name text NOT NULL DEFAULT '',
    -- The one-time value that the result of this run has to name.
    nonce text NOT NULL DEFAULT '',
    run_id bigint,
    run_url text,
    -- GitHub may or may not have started a run.
    dispatching boolean NOT NULL DEFAULT false,
    -- The run may still be going on.
    run_open boolean NOT NULL DEFAULT false,
    -- Nobody picked it up, so it is stopped and started elsewhere.
    falling_back boolean NOT NULL DEFAULT false,
    cancels integer NOT NULL DEFAULT 0,
    dispatched_at timestamptz,
    deadline timestamptz,
    -- What its model calls cost, and what those calls can cost whose price is not known yet.
    spent_usd double precision NOT NULL DEFAULT 0,
    held_usd double precision NOT NULL DEFAULT 0,
    -- Part of the address of the previews, which nobody can guess.
    preview_token text NOT NULL UNIQUE,
    was_posted boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz
);

CREATE INDEX proofs_waiting ON proofs (available_at) WHERE status NOT IN ('done', 'replaced');
CREATE INDEX proofs_pull ON proofs (repo_id, number, id);
CREATE INDEX proofs_leftover ON proofs (id) WHERE run_open OR dispatching;

-- Pictures and videos. The runner sent them, and the server checked them.
CREATE TABLE proof_files (
    proof_id bigint NOT NULL REFERENCES proofs ON DELETE CASCADE,
    name text NOT NULL,
    bytes bytea NOT NULL,
    PRIMARY KEY (proof_id, name)
);

-- They are compressed already, and a part of a video can be read without the rest.
ALTER TABLE proof_files ALTER COLUMN bytes SET STORAGE EXTERNAL;

-- The one comment about proofs on each pull request.
CREATE TABLE proof_comments (
    repo_id bigint NOT NULL,
    number bigint NOT NULL,
    comment_id bigint NOT NULL,
    PRIMARY KEY (repo_id, number)
);

CREATE TABLE proof_settings (
    id boolean PRIMARY KEY DEFAULT true CHECK (id),
    data jsonb NOT NULL
);

-- A call is paid for by a review, a reading or a proof.
ALTER TABLE reservations
    ADD COLUMN proof_id bigint,
    DROP CONSTRAINT IF EXISTS reservations_check,
    ADD CONSTRAINT reservations_owner CHECK (num_nonnulls(review_id, reading_id, proof_id) = 1);
