CREATE TABLE organizations (
    organization_id uuid PRIMARY KEY,
    parent_id uuid REFERENCES organizations,
    name text NOT NULL CHECK (octet_length(name) BETWEEN 1 AND 256),
    sort_order integer NOT NULL DEFAULT 0 CHECK (sort_order >= 0),
    active boolean NOT NULL DEFAULT true,
    CHECK (parent_id IS DISTINCT FROM organization_id)
);

CREATE INDEX organizations_children ON organizations (parent_id, sort_order, organization_id);

ALTER TABLE users
    ADD COLUMN organization_id uuid REFERENCES organizations ON DELETE SET NULL,
    ADD COLUMN email text,
    ADD COLUMN job_grade text,
    ADD COLUMN position text,
    ADD COLUMN bio text;

CREATE INDEX users_organization ON users (organization_id);

ALTER TABLE admin_audit_logs
    DROP CONSTRAINT admin_audit_logs_action_check,
    ADD CONSTRAINT admin_audit_logs_action_check CHECK (action IN (
        'user.update', 'session.revoke', 'room.archive.set',
        'user.create', 'organization.create', 'organization.update'
    ));
