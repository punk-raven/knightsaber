-- Providers were stored under their names for people. From now on it is the id, which never changes.
CREATE FUNCTION provider_id(name text) RETURNS text LANGUAGE sql IMMUTABLE RETURN
    CASE name WHEN 'OpenRouter' THEN 'open_router' WHEN 'MeshAPI' THEN 'mesh_api'
              WHEN 'Claude Platform' THEN 'anthropic' WHEN 'Gemini' THEN 'gemini'
              ELSE name END;
UPDATE spending SET gateway = provider_id(gateway);
UPDATE reservations SET gateway = provider_id(gateway);
UPDATE model_calls SET gateway = provider_id(gateway);
UPDATE reviews SET gateways = ARRAY(
    SELECT provider_id(name) FROM unnest(gateways) WITH ORDINALITY AS used (name, place)
    ORDER BY place
) WHERE gateways <> '{}';
DROP FUNCTION provider_id;

-- What each provider that was asked had to do with a call, in turn. The call itself has the sum.
CREATE TABLE model_call_shares (
    call_id bigint NOT NULL REFERENCES model_calls ON DELETE CASCADE,
    place integer NOT NULL,
    gateway text NOT NULL,
    model text NOT NULL,
    input_tokens bigint NOT NULL,
    -- The parts of the input that were read from and written to a cache.
    cached_tokens bigint NOT NULL,
    cache_write_tokens bigint NOT NULL,
    output_tokens bigint NOT NULL,
    thinking_tokens bigint,
    turns integer NOT NULL,
    cost_usd double precision NOT NULL,
    estimated_usd double precision NOT NULL,
    -- Why this provider gave no answer.
    problem text,
    PRIMARY KEY (call_id, place)
);

-- Older calls only know who was asked last.
INSERT INTO model_call_shares
SELECT id, 0, gateway, model, input_tokens, 0, 0, output_tokens, thinking_tokens, turns, cost_usd,
       estimated_usd, problem
FROM model_calls;

CREATE TABLE providers (
    id text PRIMARY KEY,
    -- Only an own server has one.
    address text,
    -- Encrypted. Null when the key is in the environment, or when an own server needs none.
    api_key bytea,
    -- The last characters of that key, to tell keys apart.
    key_end text,
    -- Whether someone connected it in the panel. The others are here because of the environment.
    is_saved boolean NOT NULL DEFAULT false,
    is_on boolean NOT NULL DEFAULT true,
    day_usd double precision NOT NULL DEFAULT 5,
    month_usd double precision NOT NULL DEFAULT 50,
    waits_at_limit boolean NOT NULL DEFAULT false,
    -- When the provider last took the key.
    accepted_at timestamptz,
    -- Why it cannot be used now: the name of a CallProblem.
    problem text,
    listed_at timestamptz
);

CREATE TABLE provider_models (
    provider text NOT NULL REFERENCES providers ON DELETE CASCADE,
    id text NOT NULL,
    name text NOT NULL,
    context bigint,
    max_output bigint,
    can_think boolean NOT NULL DEFAULT false,
    -- What the provider or the price catalog says, and what someone entered. The latter counts.
    listed_price jsonb,
    own_price jsonb,
    is_on boolean NOT NULL DEFAULT false,
    -- False for one that is in use although the provider no longer lists it.
    is_listed boolean NOT NULL DEFAULT true,
    -- The provider lists it but refused it for this key.
    is_refused boolean NOT NULL DEFAULT false,
    PRIMARY KEY (provider, id)
);

-- The last copy of the price catalog that could be read.
CREATE TABLE price_catalog (
    is_only boolean PRIMARY KEY DEFAULT true CHECK (is_only),
    data jsonb NOT NULL,
    fetched_at timestamptz NOT NULL DEFAULT now()
);
