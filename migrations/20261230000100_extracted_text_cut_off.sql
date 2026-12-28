-- Whether a file's extracted text is all of it.
-- Design: docs/architecture/content-extraction.md § What is stored.
--
-- Text is kept up to a limit, and it stops before the word that would go
-- over it, so its length does not say whether anything is missing. Data
-- protection has to know: a file whose end nobody read counts as partly
-- read. The reader knows, and writes it down here.
--
-- NULL: the row has no text, or it is from before this column. Every
-- server writes it for new text, so there is no default to hide behind.
--
-- A nullable column without a default changes the catalogue only, whatever
-- the size of the table. Its row-level security covers the new column.
ALTER TABLE storage.blob_extracted_text
    ADD COLUMN IF NOT EXISTS cut_off boolean;

COMMENT ON COLUMN storage.blob_extracted_text.cut_off IS
    'The file has more text than is kept here. NULL: no text, or not known '
    '(written before this column).';
