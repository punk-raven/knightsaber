-- How the change compares with the issues that it closes, or why it was not compared. Missing when the
-- check is off and when no issue is linked.
ALTER TABLE reviews ADD COLUMN tickets jsonb;
