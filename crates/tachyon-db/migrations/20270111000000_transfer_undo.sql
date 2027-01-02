-- What undo needs to be safe. `transfer_rows.written_at` is now set from the row's
-- document as the row is written, in the same transaction: the `updated_at` the import
-- gave it, and NULL for a dry run's rows, which wrote nothing; no default stands in.
-- `transfers.undo_until`: while an undo runs, how long it holds the transfer; no run, dry
-- run or resume starts until it's past, nor a second undo.
ALTER TABLE transfer_rows ALTER COLUMN written_at DROP DEFAULT;
ALTER TABLE transfers ADD COLUMN undo_until timestamptz NULL;
