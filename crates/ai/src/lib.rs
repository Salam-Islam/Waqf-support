//! IA des agents (P6, AI.md, ADR 0005 et 0018) : un port unique vers le modèle, sans aucun outil qui agit.
//!
//! - [`profile`] : tailles, délai et hébergement du modèle choisi (ADR 0025), dont les autres modules prennent leurs bornes ;
//! - [`llm`] : le port [`llm::LlmClient`] (format compatible OpenAI derrière l'adaptateur), la requête et ses bornes ;
//! - [`redact`] : masquage réversible des données personnelles, seul chemin pour faire entrer un texte dans une requête ;
//! - [`detector`] : second filet, un détecteur local relit le texte masqué ;
//! - [`context`] : sources validées et question du contact assemblées en une requête bornée ;
//! - [`form`] : fiche à choix fermés, seule chose tirée d'un message qui part vers un modèle externe ;
//! - [`guard`] : heures, avis religieux et compte de mosquée, que l'IA ne traite jamais ;
//! - [`opinion`] : second avis du modèle local sur le sujet, qui ne peut que retenir davantage ;
//! - [`verify`] : contrat de sortie du modèle et ses vérifications, avant de montrer quoi que ce soit ;
//! - [`summary`] : sommaire des fiches que le modèle lit pour choisir (ADR 0029) ;
//! - [`draft`] : un brouillon, de la question à la réponse vérifiée ;
//! - [`outside`] : la même réponse, écrite par un service extérieur à qui seule la fiche part ;
//! - [`personal`] : noms, adresses et secrets annoncés ou déjà connus, pour le masquage ;
//! - [`budget`] : plafond journalier d'appels et de jetons, vérifié avant chaque appel ;
//! - [`recap`] : résumé d'un échange pour un agent, vérifié de même ;
//! - [`translate`] : traduction d'un texte pour un agent, vérifiée sans la comprendre ;
//! - [`trial`] : essai d'un service extérieur, avec une phrase inventée ;
//! - [`scripted`] : faux modèle aux réponses écrites d'avance (tests, simulation) ;
//! - [`order`] : un ordre tapé par l'équipe, une ligne d'un menu fermé (P1-T25b) ;
//! - [`speech`] : un ordre dit à voix haute, mis par écrit (P1-T25d, ADR 0021) ;
//! - [`tell`] : ce que l'équipe dicte, mis en une réponse à relire (P1-T25c) ;
//! - [`openai`] : adaptateur réseau au format compatible OpenAI (llama.cpp, vLLM, Mistral, etc.) ; avec [`speech`], qui passe par lui, seule I/O de la crate.

pub mod budget;
pub mod context;
pub mod detector;
pub mod draft;
pub mod form;
pub mod guard;
pub mod llm;
pub mod openai;
pub mod opinion;
pub mod order;
pub mod outside;
pub mod personal;
pub mod profile;
pub mod recap;
pub mod redact;
pub mod scripted;
pub mod speech;
pub mod summary;
pub mod tell;
pub mod translate;
pub mod trial;
pub mod verify;
mod worship;
