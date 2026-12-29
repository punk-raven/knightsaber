-- One answer can be about several comments. All three are missing in answers from before this. When a
-- comment of their conversation is deleted, they lose their texts if they came after it.
ALTER TABLE answers
    -- The comment whose text is the question. It need not be the one of this row.
    ADD COLUMN asked_id bigint,
    -- Every comment of people that the answer read or covers.
    ADD COLUMN read_ids bigint[],
    -- Those that were deleted before the answer was finished. Its text goes once it is posted.
    ADD COLUMN deleted_ids bigint[];
