-- When each ledger row was written: the time of the transaction that wrote its document,
-- as the document's `updated_at` then read. Undo compares the two to tell a document
-- someone changed after the import wrote it, on a transfer that never finished too.
-- Rows written before this column read NULL, and undo falls back to `finished_at`.
ALTER TABLE transfer_rows ADD COLUMN written_at timestamptz NULL;
ALTER TABLE transfer_rows ALTER COLUMN written_at SET DEFAULT now();
