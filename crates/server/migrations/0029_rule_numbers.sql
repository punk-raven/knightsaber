-- Rules that somebody wants to keep although most of their findings were rejected. Only findings that
-- were reported after that can suggest a pause again.
CREATE TABLE kept_rules (
    -- The id of a rule of a pack, or the key that findings of team rules have.
    rule text PRIMARY KEY,
    kept_at timestamptz NOT NULL DEFAULT now()
);

-- Few reviews have a finding that names a rule, and only those are read to count them. The query has
-- to say the same words.
CREATE INDEX reviews_with_rules ON reviews (finished_at)
    WHERE findings @? '$[*].rule ? (exists(@.team_rule) || exists(@.pack_rule))';
