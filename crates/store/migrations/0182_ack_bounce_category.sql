-- P1-T16c : l'avis de non-remise d'un accusé a sa catégorie. Relié à sa demande, il ne demande aucun geste : il ne retient ni
-- la résolution, ni la fermeture automatiques, à la différence de l'avis d'une réponse (`bounce`).
ALTER TABLE email_meta DROP CONSTRAINT email_meta_category_check;
ALTER TABLE email_meta ADD CONSTRAINT email_meta_category_check
  CHECK (category IN ('human', 'auto_reply_header', 'auto_reply_subject', 'bulk', 'bounce', 'ack_bounce', 'read_receipt',
                      'spam', 'loop'));
