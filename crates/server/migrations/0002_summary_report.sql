-- What the summary comment says apart from the findings, which change without a new review. Comments
-- from before this have none until their pull request is reviewed again.
ALTER TABLE summary_comments
    DROP COLUMN opening,
    DROP COLUMN closing,
    ADD COLUMN report jsonb;

-- Finished texts in the old format, which waited to be posted. Their reviews run again and reuse what
-- the finder answered, if it was kept.
UPDATE reviews SET draft = NULL WHERE draft IS NOT NULL;
