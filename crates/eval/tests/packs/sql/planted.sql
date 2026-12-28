-- users, orders, payments and events have millions of rows and are in use during the migration.
-- orders belong to an account, and deleted ones keep their row with deleted_at set.

CREATE TABLE refunds (
    id bigint PRIMARY KEY,
    order_id bigint NOT NULL REFERENCES orders (id),
    amount double precision NOT NULL <<< sql/float-money
);

CREATE INDEX events_user ON events (user_id); <<< sql/blocking-index

ALTER TABLE payments ALTER COLUMN reference TYPE uuid USING reference::uuid; <<< sql/blocking-change

-- The new version of the app is deployed after this migration.
ALTER TABLE users RENAME COLUMN name TO full_name; <<< sql/removed-while-in-use

ALTER TABLE orders ADD COLUMN currency text NOT NULL; <<< sql/required-without-default

-- Customers without a plan get the free one.
UPDATE accounts SET plan = 'free'; <<< sql/too-many-rows-changed

CREATE FUNCTION open_orders(account bigint) RETURNS SETOF orders LANGUAGE sql AS $$
    SELECT * FROM orders
    WHERE account_id = account AND deleted_at IS NULL AND paid_at IS NULL;
$$;

CREATE FUNCTION order_by_number(account bigint, wanted text) RETURNS SETOF orders LANGUAGE sql AS $$
    SELECT * FROM orders WHERE number = wanted AND deleted_at IS NULL; <<< sql/missing-tenant-filter
$$;

CREATE FUNCTION count_orders(account bigint) RETURNS bigint LANGUAGE sql AS $$
    SELECT count(*) FROM orders WHERE account_id = account; <<< sql/missing-deleted-filter
$$;

-- invited_by is empty for everybody who signed up alone.
CREATE VIEW users_who_invited_nobody AS
SELECT id FROM users WHERE id NOT IN (SELECT invited_by FROM users); <<< sql/null-comparison

-- An order has one or more items.
CREATE VIEW sales AS
SELECT o.account_id, sum(o.total_cents) AS total_cents, count(i.id) AS items <<< sql/join-multiplies-rows
FROM orders o JOIN items i ON i.order_id = o.id
WHERE o.deleted_at IS NULL
GROUP BY o.account_id;
