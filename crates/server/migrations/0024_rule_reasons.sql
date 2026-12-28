-- What helps reviews to understand an own rule. Each part is missing when the admin wrote nothing.
-- Rules from files keep theirs in rules.claim.
ALTER TABLE own_knowledge
    ADD COLUMN reason text,
    ADD COLUMN bad_example text,
    ADD COLUMN good_example text;
