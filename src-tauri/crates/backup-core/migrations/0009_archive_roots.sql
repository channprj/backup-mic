BEGIN IMMEDIATE;

-- NULL means the current backup folder, so choosing or following a folder never rewrites every row.
ALTER TABLE recordings ADD COLUMN archive_root TEXT;
ALTER TABLE additional_files ADD COLUMN archive_root TEXT;

INSERT INTO schema_migrations(version, applied_at)
VALUES (9, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'));

COMMIT;
