CREATE TYPE answer_status AS ENUM
    ('queued', 'running', 'posting', 'posted', 'saved', 'ignored', 'failed');

-- One reply below a finding, or one text that was tried in the panel. A comment stays here without
-- its text when it gets no answer, so that it is never looked at twice.
CREATE TABLE answers (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Missing when it was tried in the panel.
    comment_id bigint UNIQUE,
    -- The first comment of the conversation.
    thread_id bigint,
    installation_id bigint NOT NULL,
    repo_id bigint NOT NULL,
    -- Only for calling GitHub and for display, because it can change.
    repo text NOT NULL,
    number bigint NOT NULL,
    -- The finding that it is about, once that is known.
    fingerprint text,
    commenter text NOT NULL,
    question text NOT NULL DEFAULT '',
    head_sha text NOT NULL DEFAULT '',
    -- Nothing is posted, and nothing changes.
    is_silent boolean NOT NULL DEFAULT true,
    status answer_status NOT NULL DEFAULT 'queued',
    -- What it leads to. The names are those of `Verdict` in the server.
    outcome text,
    reply text,
    -- The newest comment that it answers too.
    covers bigint,
    -- The answer on GitHub.
    reply_id bigint,
    -- Why there is no answer.
    note text,
    was_edited boolean NOT NULL DEFAULT false,
    was_deleted boolean NOT NULL DEFAULT false,
    -- The model is needed, but there is no money for it until the limit is reset.
    over_limit boolean NOT NULL DEFAULT false,
    attempts integer NOT NULL DEFAULT 0,
    -- Stops a worker that has lost its lease from changing anything.
    claim integer NOT NULL DEFAULT 0,
    available_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    spent_usd double precision NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz
);

CREATE INDEX answers_open ON answers (available_at)
    WHERE status IN ('queued', 'running', 'posting');
CREATE INDEX answers_pull_request ON answers (repo_id, number);
CREATE INDEX answers_thread ON answers (thread_id);

-- What people decided about a finding of a pull request. The last decision counts.
CREATE TABLE finding_decisions (
    repo_id bigint NOT NULL,
    number bigint NOT NULL,
    fingerprint text NOT NULL,
    kind text NOT NULL CHECK (kind IN ('wrong', 'fixed', 'set_aside')),
    decided_by text NOT NULL,
    -- The finding as it was then, to recognize it when it is reported in other words.
    finding jsonb NOT NULL,
    decided_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, number, fingerprint)
);

-- What people gave as a reason, in one general sentence. Two pull requests with the same one make a
-- suggestion, which counts only after an admin has added it.
CREATE TABLE lessons (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    repo text NOT NULL,
    text text NOT NULL,
    -- An admin has added it or does not want it.
    is_settled boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX lessons_repo ON lessons (repo_id, id);

CREATE TABLE lesson_sources (
    lesson_id bigint NOT NULL REFERENCES lessons ON DELETE CASCADE,
    number bigint NOT NULL,
    PRIMARY KEY (lesson_id, number)
);

-- A call is made and paid for by a review, a reading, a proof or an answer.
ALTER TABLE model_calls
    ADD COLUMN answer_id bigint REFERENCES answers ON DELETE CASCADE,
    DROP CONSTRAINT model_calls_check,
    ADD CONSTRAINT model_calls_owner CHECK (num_nonnulls(review_id, reading_id, answer_id) = 1);

CREATE INDEX model_calls_answer ON model_calls (answer_id) WHERE answer_id IS NOT NULL;

ALTER TABLE reservations
    ADD COLUMN answer_id bigint,
    DROP CONSTRAINT reservations_owner,
    ADD CONSTRAINT reservations_owner
        CHECK (num_nonnulls(review_id, reading_id, proof_id, answer_id) = 1);

-- What the summary comment lists, so that a decision can write it again. Comments from before this
-- have none, and then the last review tells it. Every change of what the comment has to say makes a
-- new version, so that whoever wrote an older one notices.
ALTER TABLE summary_comments
    ADD COLUMN open jsonb,
    ADD COLUMN version integer NOT NULL DEFAULT 0;
