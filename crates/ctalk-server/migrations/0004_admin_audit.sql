CREATE TABLE admin_audit_logs (
    audit_id uuid PRIMARY KEY,
    actor_user_id uuid NOT NULL REFERENCES users(user_id),
    action text NOT NULL CHECK (action IN ('user.update','session.revoke','room.archive.set')),
    target_id uuid NOT NULL,
    occurred_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    result text NOT NULL
);

CREATE INDEX admin_audit_logs_order ON admin_audit_logs (occurred_at DESC, audit_id DESC);
