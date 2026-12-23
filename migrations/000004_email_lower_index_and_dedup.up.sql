-- Functional case-insensitive unique index matching UserRepository.GetByEmail (WHERE LOWER(email) = LOWER($1))
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_email_lower ON users (LOWER(email));

-- Drop redundant indexes already covered by UNIQUE / composite indexes
DROP INDEX IF EXISTS idx_users_email;
DROP INDEX IF EXISTS idx_vault_members_vault_id;
DROP INDEX IF EXISTS idx_vault_items_vault_id;

-- Partial index for active pending invites lookup
CREATE INDEX IF NOT EXISTS idx_user_invites_pending ON user_invites (expires_at) WHERE used_at IS NULL;
