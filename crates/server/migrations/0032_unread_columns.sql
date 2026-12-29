-- Nothing reads these. What a review costs is in spent_usd and model_calls.
ALTER TABLE model_call_shares DROP COLUMN cached_tokens, DROP COLUMN cache_write_tokens;
ALTER TABLE reviews DROP COLUMN cost_usd, DROP COLUMN unpriced_calls;
ALTER TABLE answers DROP COLUMN head_sha;
ALTER TABLE rule_guides DROP COLUMN added_by;
