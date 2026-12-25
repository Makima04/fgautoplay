BEGIN;

CREATE TABLE IF NOT EXISTS fgo_admins (
    id text PRIMARY KEY,
    username text UNIQUE NOT NULL,
    password_hash text NOT NULL,
    must_change_password boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

ALTER TABLE fgo_admins
    ADD COLUMN IF NOT EXISTS must_change_password boolean NOT NULL DEFAULT false;

CREATE TABLE IF NOT EXISTS fgo_admin_sessions (
    token_hash bytea PRIMARY KEY,
    admin_id text NOT NULL REFERENCES fgo_admins(id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE IF NOT EXISTS fgo_members (
    id text PRIMARY KEY,
    name text UNIQUE NOT NULL,
    token_hash bytea UNIQUE NOT NULL,
    status text NOT NULL DEFAULT 'enabled' CHECK (status IN ('enabled', 'revoked')),
    max_concurrency integer NOT NULL DEFAULT 1 CHECK (max_concurrency BETWEEN 1 AND 8),
    idle_slots integer NOT NULL DEFAULT 0 CHECK (idle_slots >= 0),
    active_count integer NOT NULL DEFAULT 0 CHECK (active_count >= 0),
    last_heartbeat timestamptz,
    created_at timestamptz NOT NULL DEFAULT clock_timestamp()
);

CREATE TABLE IF NOT EXISTS fgo_srv_orders (
    id text PRIMARY KEY,
    code_hash bytea UNIQUE NOT NULL,
    code_enc text NOT NULL,
    note text,
    quest text,
    service_type text NOT NULL DEFAULT 'free_quest'
        CHECK (service_type IN ('main_story', 'free_quest', 'main_and_free', 'grand_duel', 'monthly_loop')),
    service_config jsonb NOT NULL DEFAULT '{}'::jsonb,
    account_alias text,
    paused boolean NOT NULL DEFAULT false,
    next_run_at timestamptz,
    state text NOT NULL DEFAULT 'unused'
        CHECK (state IN ('unused', 'queued', 'running', 'completed', 'review', 'closed')),
    runs integer NOT NULL DEFAULT 1 CHECK (runs BETWEEN 1 AND 999),
    done integer NOT NULL DEFAULT 0 CHECK (done >= 0 AND done <= runs),
    assigned_member_id text REFERENCES fgo_members(id) ON DELETE SET NULL,
    instance text,
    lease text,
    expires_at timestamptz,
    phase text NOT NULL DEFAULT 'queued',
    ap_committed boolean NOT NULL DEFAULT false,
    review_reason text,
    issued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    queued_at timestamptz,
    CHECK ((state = 'running') = (lease IS NOT NULL AND expires_at IS NOT NULL)),
    CHECK (state <> 'completed' OR done = runs)
);

-- Idempotent upgrade path for databases created before voucher-bound service types.
ALTER TABLE fgo_srv_orders
    ADD COLUMN IF NOT EXISTS service_type text,
    ADD COLUMN IF NOT EXISTS service_config jsonb NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN IF NOT EXISTS account_alias text,
    ADD COLUMN IF NOT EXISTS paused boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS next_run_at timestamptz;

-- The encrypted binding lives on the parent order, never in a public service config.
ALTER TABLE fgo_srv_orders
    ADD COLUMN IF NOT EXISTS login_enc bytea,
    ADD COLUMN IF NOT EXISTS login_mode text,
    ADD COLUMN IF NOT EXISTS login_taken boolean NOT NULL DEFAULT false,
    ADD COLUMN IF NOT EXISTS login_pending_until timestamptz,
    ADD COLUMN IF NOT EXISTS auto_requeue_count integer NOT NULL DEFAULT 0;

CREATE OR REPLACE FUNCTION fgo_manage_order_login() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.state IN ('completed', 'closed') THEN
        NEW.login_enc := NULL;
        NEW.login_mode := NULL;
    END IF;
    IF NEW.state <> 'unused' THEN
        NEW.login_pending_until := NULL;
    END IF;
    IF NEW.lease IS DISTINCT FROM OLD.lease OR NEW.state <> 'running' THEN
        NEW.login_taken := false;
    END IF;
    RETURN NEW;
END;
$$;

DROP TRIGGER IF EXISTS fgo_order_login_lifecycle ON fgo_srv_orders;
CREATE TRIGGER fgo_order_login_lifecycle BEFORE UPDATE ON fgo_srv_orders
FOR EACH ROW EXECUTE FUNCTION fgo_manage_order_login();

-- Drop legacy unnamed CHECK constraints BEFORE backfilling `runs = 1` on `unused` rows
-- (old constraint required `(state = 'unused') = (runs IS NULL)`).
DO $$
DECLARE
    con record;
BEGIN
    FOR con IN
        SELECT c.conname
        FROM pg_constraint c
        JOIN pg_class t ON t.oid = c.conrelid
        WHERE t.relname = 'fgo_srv_orders'
          AND c.contype = 'c'
          AND c.conname NOT IN (
              'fgo_srv_orders_service_type_chk',
              'fgo_srv_orders_runs_chk',
              'fgo_srv_orders_done_chk',
              'fgo_srv_orders_state_chk',
              'fgo_srv_orders_lease_chk',
              'fgo_srv_orders_completed_chk'
          )
    LOOP
        EXECUTE format('ALTER TABLE fgo_srv_orders DROP CONSTRAINT %I', con.conname);
    END LOOP;
END $$;

UPDATE fgo_srv_orders
SET service_type = 'free_quest'
WHERE service_type IS NULL;

UPDATE fgo_srv_orders
SET service_config = jsonb_build_object(
        'quest', COALESCE(NULLIF(quest, ''), '未指定关卡'),
        'runs', COALESCE(runs, 1),
        'allow_apple', false
    )
WHERE service_type = 'free_quest' AND service_config = '{}'::jsonb;

UPDATE fgo_srv_orders
SET runs = 1
WHERE runs IS NULL;

ALTER TABLE fgo_srv_orders
    ALTER COLUMN service_type SET NOT NULL,
    ALTER COLUMN service_type SET DEFAULT 'free_quest',
    ALTER COLUMN runs SET NOT NULL,
    ALTER COLUMN runs SET DEFAULT 1;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'fgo_srv_orders_service_type_chk') THEN
        ALTER TABLE fgo_srv_orders ADD CONSTRAINT fgo_srv_orders_service_type_chk
            CHECK (service_type IN ('main_story', 'free_quest', 'main_and_free', 'grand_duel', 'monthly_loop'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'fgo_srv_orders_runs_chk') THEN
        ALTER TABLE fgo_srv_orders ADD CONSTRAINT fgo_srv_orders_runs_chk
            CHECK (runs BETWEEN 1 AND 999);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'fgo_srv_orders_done_chk') THEN
        ALTER TABLE fgo_srv_orders ADD CONSTRAINT fgo_srv_orders_done_chk
            CHECK (done >= 0 AND done <= runs);
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'fgo_srv_orders_state_chk') THEN
        ALTER TABLE fgo_srv_orders ADD CONSTRAINT fgo_srv_orders_state_chk
            CHECK (state IN ('unused', 'queued', 'running', 'completed', 'review', 'closed'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'fgo_srv_orders_lease_chk') THEN
        ALTER TABLE fgo_srv_orders ADD CONSTRAINT fgo_srv_orders_lease_chk
            CHECK ((state = 'running') = (lease IS NOT NULL AND expires_at IS NOT NULL));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'fgo_srv_orders_completed_chk') THEN
        ALTER TABLE fgo_srv_orders ADD CONSTRAINT fgo_srv_orders_completed_chk
            CHECK (state <> 'completed' OR done = runs);
    END IF;
END $$;

CREATE TABLE IF NOT EXISTS fgo_monthly_runs (
    id text PRIMARY KEY,
    order_id text NOT NULL REFERENCES fgo_srv_orders(id) ON DELETE CASCADE,
    run_date date NOT NULL,
    state text NOT NULL DEFAULT 'queued'
        CHECK (state IN ('queued', 'running', 'completed', 'review', 'skipped')),
    snapshot_config jsonb NOT NULL DEFAULT '{}'::jsonb,
    assigned_member_id text REFERENCES fgo_members(id) ON DELETE SET NULL,
    instance text,
    lease text,
    expires_at timestamptz,
    phase text NOT NULL DEFAULT 'queued',
    ap_committed boolean NOT NULL DEFAULT false,
    review_reason text,
    queued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    completed_at timestamptz,
    UNIQUE (order_id, run_date),
    CHECK ((state = 'running') = (lease IS NOT NULL AND expires_at IS NOT NULL))
);

CREATE INDEX IF NOT EXISTS fgo_srv_orders_waiting
    ON fgo_srv_orders (queued_at, id)
    WHERE state = 'queued';

CREATE INDEX IF NOT EXISTS fgo_srv_orders_recent
    ON fgo_srv_orders ((COALESCE(queued_at, issued_at)) DESC, id);

CREATE INDEX IF NOT EXISTS fgo_srv_orders_member_active
    ON fgo_srv_orders (assigned_member_id, state)
    WHERE state IN ('running', 'review');

CREATE INDEX IF NOT EXISTS fgo_monthly_runs_waiting
    ON fgo_monthly_runs (queued_at, id)
    WHERE state = 'queued';

CREATE INDEX IF NOT EXISTS fgo_monthly_runs_order_recent
    ON fgo_monthly_runs (order_id, run_date DESC);

COMMIT;
