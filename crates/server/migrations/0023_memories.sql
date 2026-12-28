-- What merged pull requests changed, in the words of their reviews.
CREATE TABLE memories (
    repo_id bigint NOT NULL,
    number bigint NOT NULL,
    installation_id bigint NOT NULL,
    repo text NOT NULL,
    -- Only reviews of changes to the same branch see it.
    base_ref text NOT NULL,
    merged_at timestamptz NOT NULL,
    -- Missing once it is forgotten. The number stays, so that it does not come back.
    summary text,
    -- Every changed file with its version right after the merge, which is empty for a deleted one.
    files jsonb NOT NULL DEFAULT '{}',
    words tsvector NOT NULL
        GENERATED ALWAYS AS (to_tsvector('english', coalesce(summary, ''))) STORED,
    -- When a review last saw it. Only for people: it changes nothing about the order.
    last_used_at timestamptz,
    PRIMARY KEY (repo_id, number)
);

-- Pull requests that were merged and not looked at yet.
CREATE TABLE merges (
    repo_id bigint NOT NULL,
    number bigint NOT NULL,
    installation_id bigint NOT NULL,
    repo text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    available_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, number)
);

-- Turning memories into vectors is paid for by no review, reading, proof or answer.
ALTER TABLE reservations
    DROP CONSTRAINT reservations_owner,
    ADD CONSTRAINT reservations_owner
        CHECK (num_nonnulls(review_id, reading_id, proof_id, answer_id) <= 1);

-- What helps an admin to clean up. Nothing is deleted or switched off because of it.
ALTER TABLE own_knowledge
    -- The last review of a change to its files.
    ADD COLUMN last_used_at timestamptz,
    -- Before this, nobody counted.
    ADD COLUMN counted_since timestamptz NOT NULL DEFAULT now(),
    -- When somebody last looked whether a repository has its files, and when one had.
    ADD COLUMN files_checked_at timestamptz,
    ADD COLUMN files_seen_at timestamptz;

-- When the files of the repository were last compared with that.
ALTER TABLE sweeps ADD COLUMN files_checked_at timestamptz;

-- The merged pull requests that a review was told about.
ALTER TABLE reviews ADD COLUMN memories bigint[] NOT NULL DEFAULT '{}';
