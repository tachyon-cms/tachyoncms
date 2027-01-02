-- What undo needs to be safe. `transfer_rows.written_at`: the `updated_at` the import gave
-- the row's document, read from the document as the row is written in the same
-- transaction (so the start of the batch's transaction); NULL for a dry run's rows, which
-- wrote nothing. Undo compares it with the document's `updated_at` to tell a document
-- someone changed after the import wrote it, on a transfer that never finished too.
-- `transfers.undo_until`: while an undo runs, how long it holds the transfer; no run, dry
-- run or resume starts until it's past, nor a second undo.
ALTER TABLE transfer_rows ADD COLUMN written_at timestamptz NULL;
ALTER TABLE transfers ADD COLUMN undo_until timestamptz NULL;
