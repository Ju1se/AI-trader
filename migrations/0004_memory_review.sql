-- Diagram 6 ORGANIZE: a lesson written when a task is settled is reviewed by a person before
-- any later task is shown it. When it was reviewed, and what the reviewer added to it.
ALTER TABLE curated_memory ADD COLUMN reviewed_epoch_s BIGINT;
ALTER TABLE curated_memory ADD COLUMN review_note TEXT;
-- The date the source task worked as of: a lesson is shown to no task of an earlier date.
ALTER TABLE curated_memory ADD COLUMN as_of_date TEXT;
