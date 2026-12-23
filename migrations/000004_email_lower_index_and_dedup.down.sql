DROP INDEX IF EXISTS idx_user_invites_pending;
DROP INDEX IF EXISTS idx_users_email_lower;

CREATE INDEX IF NOT EXISTS idx_users_email ON users (email);
CREATE INDEX IF NOT EXISTS idx_vault_members_vault_id ON vault_members (vault_id);
CREATE INDEX IF NOT EXISTS idx_vault_items_vault_id ON vault_items (vault_id);
