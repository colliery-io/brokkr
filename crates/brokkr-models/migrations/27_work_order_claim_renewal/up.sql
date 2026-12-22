-- Migration: an agent renews its claim on a work order (BROKKR-T-0424)
--
-- A claim was a fixed lease: the stale-claim task returned a CLAIMED work
-- order to PENDING when `claimed_at + claim_timeout_seconds` had passed. A
-- Job that ran longer than the claim timeout could not finish.
--
-- `renewed_at` is the time of the last renewal by the agent that holds the
-- claim. The claim is stale when
-- `GREATEST(claimed_at, renewed_at) + claim_timeout_seconds` has passed, so
-- the claim timeout now measures how long an agent may be silent. An agent
-- that does not renew leaves `renewed_at` NULL, and the rule is the old one.
--
-- `max_run_seconds` is an optional bound on the run. The agent stops watching
-- at it and reports a failure. NULL: no bound while the agent renews.

ALTER TABLE work_orders
    ADD COLUMN renewed_at TIMESTAMPTZ,
    ADD COLUMN max_run_seconds INTEGER
        CONSTRAINT work_orders_max_run_seconds_positive CHECK (max_run_seconds > 0);
