-- One question to a model, with all attempts to get it answered. Holds only numbers, names and
-- reasons from a fixed list, never what was asked or answered.
CREATE TABLE model_calls (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- The review or the reading it was made for, which takes its calls along when it is deleted.
    review_id bigint REFERENCES reviews ON DELETE CASCADE,
    reading_id bigint REFERENCES rule_readings ON DELETE CASCADE,
    -- Tells the attempts of a review or reading apart. It is the claim of the worker.
    claim integer NOT NULL,
    step text NOT NULL,
    -- Which part of the work it is about, counted from 1. A step that looks at everything has none.
    part integer,
    -- Who answered, or who was asked last.
    gateway text NOT NULL,
    model text NOT NULL,
    input_tokens bigint NOT NULL,
    -- Includes the thinking.
    output_tokens bigint NOT NULL,
    -- Null when the provider does not report it, which is not the same as none.
    thinking_tokens bigint,
    -- How often the question was sent. Zero when a limit kept it from being sent at all.
    turns integer NOT NULL,
    -- Since the attempt began.
    offset_ms bigint NOT NULL,
    duration_ms bigint NOT NULL,
    cost_usd double precision NOT NULL,
    -- The part of it that the provider did not report.
    estimated_usd double precision NOT NULL,
    -- Why there is no answer. An answered call has none.
    problem text,
    -- What went wrong before, when this was not the first time.
    asked_again text,
    CHECK (num_nonnulls(review_id, reading_id) = 1)
);

CREATE INDEX model_calls_review ON model_calls (review_id) WHERE review_id IS NOT NULL;
CREATE INDEX model_calls_reading ON model_calls (reading_id) WHERE reading_id IS NOT NULL;

-- The pull request as it was when it was last looked at. Reviews from before this have none.
ALTER TABLE reviews
    ADD COLUMN title text,
    ADD COLUMN author text,
    ADD COLUMN head_ref text,
    -- A part of the change was not reviewed, for example because of a spending limit.
    ADD COLUMN is_partial boolean NOT NULL DEFAULT false;

-- Older readings now stay for a while, so that their calls can be looked up. This is how many rules
-- a reading read or compared with the code. Readings from before this have none.
ALTER TABLE rule_readings ADD COLUMN rule_count integer;

-- For lists of the newest ones, and for those of the last days.
CREATE INDEX reviews_created ON reviews (created_at);
CREATE INDEX rule_readings_created ON rule_readings (created_at);
