BEGIN;
CREATE TABLE IF NOT EXISTS fgo_orders (
    id text PRIMARY KEY,
    code_hash bytea UNIQUE NOT NULL,
    profile text NOT NULL,
    state text NOT NULL DEFAULT 'unused'
        CHECK (state IN ('unused','queued','running','completed','review','closed')),
    runs integer CHECK (runs BETWEEN 1 AND 3),
    done integer NOT NULL DEFAULT 0 CHECK (done >= 0 AND done <= runs),
    queued_at timestamptz,
    lease text,
    expires_at timestamptz,
    CHECK ((state = 'unused') = (runs IS NULL)),
    CHECK ((state = 'running') = (lease IS NOT NULL AND expires_at IS NOT NULL)),
    CHECK (state <> 'completed' OR done = runs)
);
-- Nullable fields keep all pre-pool codes, leases and review rows valid.
ALTER TABLE fgo_orders
    ADD COLUMN IF NOT EXISTS account_alias text,
    ADD COLUMN IF NOT EXISTS account_key text,
    ADD COLUMN IF NOT EXISTS instance text,
    ADD COLUMN IF NOT EXISTS issued_at timestamptz,
    ADD COLUMN IF NOT EXISTS review_reason text;
DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_name = 'fgo_orders' AND column_name = 'ap_committed'
    ) THEN
        ALTER TABLE fgo_orders ADD COLUMN phase text NOT NULL DEFAULT 'queued';
        ALTER TABLE fgo_orders ADD COLUMN ap_committed boolean NOT NULL DEFAULT false;
        -- Pre-checkpoint active/review rows have unknown AP status: mark conservatively.
        UPDATE fgo_orders SET phase = 'legacy_unknown', ap_committed = true
            WHERE state IN ('running', 'review');
    END IF;
END $$;
-- Old codes have no reliable issue date. Keep those timestamps unknown.
ALTER TABLE fgo_orders ALTER COLUMN issued_at SET DEFAULT clock_timestamp();
CREATE INDEX IF NOT EXISTS fgo_recent_orders
    ON fgo_orders (profile, (COALESCE(queued_at,issued_at)) DESC NULLS LAST, id);

-- A legacy order owns the single slot for its mode. A pool order reserves
-- both its physical instance and its SDK identity, including while in review.
CREATE UNIQUE INDEX IF NOT EXISTS fgo_active_instance
    ON fgo_orders ((profile LIKE 'demo%'), (COALESCE(instance,'')))
    WHERE state IN ('running','review');
CREATE UNIQUE INDEX IF NOT EXISTS fgo_active_account
    ON fgo_orders ((profile LIKE 'demo%'), account_key)
    WHERE state IN ('running','review') AND account_key IS NOT NULL;
DROP INDEX IF EXISTS fgo_one_slot;
CREATE INDEX IF NOT EXISTS fgo_waiting ON fgo_orders (profile,queued_at,id)
    WHERE state = 'queued';
COMMIT;
