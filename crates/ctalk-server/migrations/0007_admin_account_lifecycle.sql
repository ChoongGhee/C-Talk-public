ALTER TABLE users ADD COLUMN must_change_password boolean NOT NULL DEFAULT false;

ALTER TABLE admin_audit_logs
    DROP CONSTRAINT admin_audit_logs_action_check,
    ADD CONSTRAINT admin_audit_logs_action_check CHECK (action IN (
        'user.update', 'session.revoke', 'room.archive.set',
        'user.create', 'user.password.reset',
        'organization.create', 'organization.update', 'organization.delete'
    ));
