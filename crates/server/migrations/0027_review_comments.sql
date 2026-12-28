-- Merged pull requests whose review comments are read once, to learn from them. A row stays for a
-- while after that, so that the same merge is not read again. No comment is kept.
CREATE TABLE merged_comments (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    repo_id bigint NOT NULL,
    number bigint NOT NULL,
    installation_id bigint NOT NULL,
    repo text NOT NULL,
    is_done boolean NOT NULL DEFAULT false,
    attempts integer NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now(),
    available_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (repo_id, number)
);

-- A call is made for a review, a reading, an answer or the comments of a merged pull request.
ALTER TABLE model_calls
    ADD COLUMN merged_id bigint REFERENCES merged_comments ON DELETE CASCADE,
    DROP CONSTRAINT model_calls_owner,
    ADD CONSTRAINT model_calls_owner
        CHECK (num_nonnulls(review_id, reading_id, answer_id, merged_id) = 1);

CREATE INDEX model_calls_merged ON model_calls (merged_id) WHERE merged_id IS NOT NULL;
