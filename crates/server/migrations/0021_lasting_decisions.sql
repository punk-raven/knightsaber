-- A decision also counts in later pull requests, as long as the code around the finding is the same.
ALTER TABLE finding_decisions
    -- Identifies the function around the finding, or its whole file. Decisions from before this have
    -- none, and count only in their own pull request.
    ADD COLUMN surroundings text,
    -- GitHub is asked until it says yes. What was never merged does not count elsewhere.
    ADD COLUMN is_merged boolean NOT NULL DEFAULT false;
