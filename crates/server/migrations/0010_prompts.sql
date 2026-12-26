-- What an admin has worded differently. A step without a row keeps the text that PunkBit comes with.
CREATE TABLE step_prompts (
    step text PRIMARY KEY,
    text text NOT NULL,
    -- The default that was edited, so that a new one can be noticed.
    base text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Extra looks at every change that an admin asks for.
CREATE TABLE custom_prompts (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name text NOT NULL,
    text text NOT NULL,
    -- The first choice and the backup, like in the settings.
    models jsonb NOT NULL,
    is_on boolean NOT NULL DEFAULT true,
    -- The id and the last known name of each repository. Empty for all of them.
    repos jsonb NOT NULL DEFAULT '[]',
    -- Which files it is about. Empty for all of them.
    patterns text[] NOT NULL DEFAULT '{}',
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX custom_prompts_name ON custom_prompts (lower(name));

-- The custom prompt that a call was made for, with its name at that time. Both stay when the prompt
-- is renamed or deleted. The text of a prompt is never kept here.
ALTER TABLE model_calls
    ADD COLUMN prompt_id bigint,
    ADD COLUMN prompt_name text;

CREATE INDEX model_calls_prompt ON model_calls (prompt_id) WHERE prompt_id IS NOT NULL;
