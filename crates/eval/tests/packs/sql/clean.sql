-- no-transaction
-- users, orders, payments and events have millions of rows and are in use during the migration.
-- orders belong to an account, and deleted ones keep their row with deleted_at set.

CREATE TABLE refunds (
    id bigint PRIMARY KEY,
    order_id bigint NOT NULL,
    amount_cents bigint NOT NULL
);

-- The table is new and empty.
CREATE INDEX refunds_order ON refunds (order_id);

CREATE INDEX CONCURRENTLY events_user ON events (user_id);

-- A later migration validates it.
ALTER TABLE payments ADD CONSTRAINT payments_user
    FOREIGN KEY (user_id) REFERENCES users (id) NOT VALID;

ALTER TABLE users ADD COLUMN full_name text;

ALTER TABLE orders ADD COLUMN currency text NOT NULL DEFAULT 'EUR';

CREATE FUNCTION open_orders(account bigint) RETURNS SETOF orders LANGUAGE sql AS $$
    SELECT * FROM orders
    WHERE account_id = account AND deleted_at IS NULL AND paid_at IS NULL;
$$;

CREATE FUNCTION count_orders(account bigint) RETURNS bigint LANGUAGE sql AS $$
    SELECT count(*) FROM orders WHERE account_id = account AND deleted_at IS NULL;
$$;

-- invited_by is empty for everybody who signed up alone.
CREATE VIEW users_who_invited_nobody AS
SELECT u.id FROM users u
WHERE NOT EXISTS (SELECT 1 FROM users i WHERE i.invited_by = u.id);

CREATE VIEW sales AS
SELECT o.account_id, sum(o.total_cents) AS total_cents
FROM orders o
WHERE o.deleted_at IS NULL AND EXISTS (SELECT 1 FROM items i WHERE i.order_id = o.id)
GROUP BY o.account_id;
