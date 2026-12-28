-- What a review said about how easily the changed code can be read. Missing for older ones.
ALTER TABLE reviews ADD COLUMN clarity jsonb;
