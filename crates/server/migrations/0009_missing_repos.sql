-- Repositories that GitHub no longer lists. What is kept about one is deleted once every look for a
-- while has missed it, because a single answer can be wrong.
CREATE TABLE missing_repos (
    repo_id bigint PRIMARY KEY,
    first_missed timestamptz NOT NULL DEFAULT now(),
    last_missed timestamptz NOT NULL DEFAULT now()
);
