-- P0-T8a — L'application ne modifie d'une invitation que sa date d'acceptation (défense en profondeur :
-- une injection SQL ailleurs ne pourrait ni changer le rôle invité, ni repousser l'expiration).
REVOKE UPDATE ON agent_invitations FROM app_rw;
GRANT UPDATE (used_at) ON agent_invitations TO app_rw;
