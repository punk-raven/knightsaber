-- What the scanners did in the last attempt of a review. Missing in reviews from before there were
-- scanners, which is not the same as nothing found. It holds no text of the scanned files.
ALTER TABLE reviews ADD COLUMN scans jsonb;

-- What is known about the single commits of a pull request, so that each is searched for secrets
-- once. A secret that was pushed stays known, also when a later commit removes it. The findings name
-- the place and the kind of a secret and never hold it.
CREATE TABLE secret_searches (
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    number bigint NOT NULL,
    commits text[] NOT NULL,
    findings jsonb NOT NULL,
    -- Files whose changes in one of these commits could not be searched.
    not_searched text[] NOT NULL,
    PRIMARY KEY (repo_id, number)
);
