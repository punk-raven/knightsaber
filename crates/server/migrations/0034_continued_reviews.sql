-- What a call probably costs. It counts when the server stops before the answer is there. Null for the
-- calls of an older version, which count at their highest price.
ALTER TABLE reservations ADD COLUMN likely_usd double precision;

-- A limit kept the review from some files that another one can read.
ALTER TABLE reviews ADD COLUMN has_more boolean NOT NULL DEFAULT false;
-- Someone has asked for the rest, so a later review of the same commit goes on with it.
ALTER TABLE reviews ADD COLUMN is_continued boolean NOT NULL DEFAULT false;
ALTER TABLE reviews DROP CONSTRAINT reviews_repo_id_number_head_sha_base_ref_key;
CREATE UNIQUE INDEX reviews_commit ON reviews (repo_id, number, head_sha, base_ref)
    WHERE NOT is_continued;
