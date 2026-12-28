use super::{Pack, PackRule};

pub(super) static PACK: Pack = Pack {
    key: "sql",
    name: "SQL and migrations",
    files: &[
        "*.sql",
        "**/migrations/**",
        "**/migrate/**",
        "**/alembic/versions/**",
        "!*.md",
    ],
    not_reported: "upper or lower case of keywords, formatting, locks on small lookup tables or on \
                   tables that the same change creates, and older migrations that already ran.",
    rules: &[
        PackRule {
            id: "sql/missing-tenant-filter",
            text: "Filter by tenant, account or owner wherever similar queries on the same table do, also in joins, updates and deletes.",
            reason: "Without the filter, one customer sees or changes the rows of another.",
            bad: "SELECT * FROM invoices WHERE number = $1; -- others also have: AND account_id = $2",
            good: "SELECT * FROM invoices WHERE number = $1 AND account_id = $2;",
        },
        PackRule {
            id: "sql/missing-deleted-filter",
            text: "Leave out rows that are marked as deleted or archived wherever similar queries on the same table do.",
            reason: "Rows that people have deleted appear again, or count in totals and limits.",
            bad: "SELECT count(*) FROM projects WHERE team_id = $1;",
            good: "SELECT count(*) FROM projects WHERE team_id = $1 AND deleted_at IS NULL;",
        },
        PackRule {
            id: "sql/blocking-index",
            text: "Build an index on a large table that is in use without blocking writes, in PostgreSQL with CONCURRENTLY and outside of a transaction.",
            reason: "A usual CREATE INDEX stops every write to the table until it is done, which can take minutes on a large one.",
            bad: "CREATE INDEX events_user ON events (user_id);",
            good: "CREATE INDEX CONCURRENTLY events_user ON events (user_id);",
        },
        PackRule {
            id: "sql/blocking-change",
            text: "Change a large table in steps that hold its lock only briefly. Avoid a new column type that rewrites it, and add a constraint as NOT VALID before validating it.",
            reason: "The change reads or rewrites every row while nobody else can use the table, so requests pile up and fail.",
            bad: "ALTER TABLE payments ADD CONSTRAINT payments_user\n  FOREIGN KEY (user_id) REFERENCES users (id);",
            good: "ALTER TABLE payments ADD CONSTRAINT payments_user\n  FOREIGN KEY (user_id) REFERENCES users (id) NOT VALID;\n-- in a later migration\nALTER TABLE payments VALIDATE CONSTRAINT payments_user;",
        },
        PackRule {
            id: "sql/removed-while-in-use",
            text: "Remove or rename a column or table only after no running code reads or writes it any more, in a release after the one that stops using it.",
            reason: "During a deployment the old version still runs, and each of its queries that names the column fails.",
            bad: "ALTER TABLE users RENAME COLUMN name TO full_name;",
            good: "ALTER TABLE users ADD COLUMN full_name text;\n-- Write both, copy the old values, read the new one, and drop name in a later release.",
        },
        PackRule {
            id: "sql/required-without-default",
            text: "Give a new NOT NULL column of a table with rows a default, or add it without NOT NULL, fill it, and require it later.",
            reason: "The migration fails as soon as the table has a row, and inserts of the version that still runs fail too.",
            bad: "ALTER TABLE orders ADD COLUMN currency text NOT NULL;",
            good: "ALTER TABLE orders ADD COLUMN currency text NOT NULL DEFAULT 'EUR';",
        },
        PackRule {
            id: "sql/too-many-rows-changed",
            text: "Limit an UPDATE or DELETE to the rows that are meant, and fill a large table in batches instead of in one statement.",
            reason: "Without a condition every row is changed for good. All rows of a large table at once keep them locked until the end.",
            bad: "UPDATE accounts SET plan = 'free';",
            good: "UPDATE accounts SET plan = 'free' WHERE plan IS NULL AND id BETWEEN $1 AND $2;",
        },
        PackRule {
            id: "sql/null-comparison",
            text: "Handle NULL on purpose: compare with IS NULL, and use NOT EXISTS instead of NOT IN when the list can hold a NULL.",
            reason: "A comparison with NULL is never true, so the query silently leaves out rows. One NULL in the list makes NOT IN return nothing at all.",
            bad: "SELECT id FROM users WHERE id NOT IN (SELECT invited_by FROM users);",
            good: "SELECT id FROM users u\nWHERE NOT EXISTS (SELECT 1 FROM users i WHERE i.invited_by = u.id);",
        },
        PackRule {
            id: "sql/join-multiplies-rows",
            text: "Add up or count rows before they are joined with another table that can have several rows for each of them.",
            reason: "Every further match repeats the row, so sums and counts come out too high.",
            bad: "SELECT o.user_id, sum(o.total) FROM orders o\nJOIN items i ON i.order_id = o.id GROUP BY o.user_id;",
            good: "SELECT o.user_id, sum(o.total) FROM orders o\nWHERE EXISTS (SELECT 1 FROM items i WHERE i.order_id = o.id)\nGROUP BY o.user_id;",
        },
        PackRule {
            id: "sql/float-money",
            text: "Store money as whole cents or as numeric, never as real, float or double precision.",
            reason: "Such types cannot hold most amounts exactly, so totals are off by cents and equal amounts do not compare as equal.",
            bad: "price double precision NOT NULL",
            good: "price_cents bigint NOT NULL",
        },
    ],
};
