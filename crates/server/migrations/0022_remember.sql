-- A comment can also ask to remember something. Several lines can, and one can ask for a review too.
ALTER TABLE review_requests
    ADD COLUMN wants_review boolean NOT NULL DEFAULT true,
    -- Emptied as soon as the request is answered.
    ADD COLUMN remember text[] NOT NULL DEFAULT '{}';

-- Someone with write access asked for it with /remember, so one pull request is enough.
ALTER TABLE lessons ADD COLUMN asked_by text;
