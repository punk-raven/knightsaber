-- Someone asked for it in the panel, so there is no comment and nobody on GitHub whose access counts.
ALTER TABLE proofs ADD COLUMN from_panel boolean NOT NULL DEFAULT false;
