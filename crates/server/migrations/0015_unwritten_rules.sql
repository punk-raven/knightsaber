-- A reading learns the written rules of a repository, or looks for rules that nobody wrote down.
ALTER TABLE rule_readings
    ADD COLUMN kind text NOT NULL DEFAULT 'written' CHECK (kind IN ('written', 'unwritten'));

-- Rules that the code keeps to although nobody wrote them down. Reviews never read this table. An
-- admin who adds one makes an entry in own_knowledge.
CREATE TABLE unwritten_rules (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    repo_id bigint NOT NULL,
    installation_id bigint NOT NULL,
    repo text NOT NULL,
    -- What it says, how to recognize it, and what was counted. Its places are paths and lines.
    rule jsonb NOT NULL,
    -- The version that was counted.
    commit_sha text NOT NULL,
    -- An admin has added it or does not want it. It is kept, so that it does not come up again.
    is_settled boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Also keeps two servers from storing the same one.
CREATE UNIQUE INDEX unwritten_rules_text ON unwritten_rules (repo_id, lower(rule ->> 'text'));
