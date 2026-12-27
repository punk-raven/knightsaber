ALTER TABLE proofs
    -- Nobody asked for it.
    ADD COLUMN is_automatic boolean NOT NULL DEFAULT false,
    -- The day whose limit it counts for. Missing for one that was asked for or could not start.
    ADD COLUMN counts_on date;

-- Several servers can find the same commit, but only one of them starts its proof.
CREATE UNIQUE INDEX proofs_automatic ON proofs (repo_id, number, head_sha) WHERE is_automatic;

CREATE INDEX reviews_ended ON reviews (finished_at) WHERE status IN ('posted', 'saved', 'skipped');
