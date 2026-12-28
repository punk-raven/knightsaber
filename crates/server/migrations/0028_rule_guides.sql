-- Rule files of other repositories, each at a fixed commit.
CREATE TABLE rule_guides (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- The repository that uses it.
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    -- Where it comes from. The number stays the same when that repository is renamed.
    source_id bigint NOT NULL,
    source text NOT NULL,
    path text NOT NULL,
    -- The branch or tag where a newer version would be, such as heads/main.
    followed text NOT NULL,
    commit_sha text NOT NULL,
    -- Kept here, so that neither a reading nor a review depends on the other repository.
    content text NOT NULL,
    patterns text[] NOT NULL,
    -- Not everybody can read it.
    is_private boolean NOT NULL,
    was_read boolean NOT NULL DEFAULT false,
    -- A version with another text that nobody has asked to read yet.
    newer_commit text,
    looked_at timestamptz,
    added_by text NOT NULL,
    added_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (repo_id, source, path)
);
