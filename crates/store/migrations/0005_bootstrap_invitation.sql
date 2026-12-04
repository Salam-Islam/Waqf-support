-- P0-T8c : invitation du premier admin (`app bootstrap-admin`), créée quand aucun agent n'existe, donc sans créateur.
-- Une invitation sans créateur ne peut inviter qu'un admin. Règle d'acceptation : store::invitations::accept.
ALTER TABLE agent_invitations
  ALTER COLUMN created_by DROP NOT NULL,
  ADD CONSTRAINT agent_invitations_bootstrap_admin_only CHECK (created_by IS NOT NULL OR role = 'admin');

-- Une seule invitation sans créateur peut être utilisée, quel que soit le niveau d'isolation des transactions
-- (le verrou d'acceptation ne suffit pas en REPEATABLE READ). Violation (23505) traduite en refus « révoquée ».
CREATE UNIQUE INDEX agent_invitations_one_bootstrap_used ON agent_invitations ((created_by IS NULL))
  WHERE created_by IS NULL AND used_at IS NOT NULL;
