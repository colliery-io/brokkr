-- Rollback: claims are fixed leases again.

ALTER TABLE work_orders
    DROP COLUMN IF EXISTS max_run_seconds,
    DROP COLUMN IF EXISTS renewed_at;
