//! IA des agents (P6, AI.md, ADR 0005 et 0018) : un port unique vers le modèle, sans aucun outil qui agit.
//!
//! - [`llm`] : le port [`llm::LlmClient`] (format compatible OpenAI derrière l'adaptateur), la requête et ses bornes ;
//! - [`redact`] : masquage réversible des données personnelles, seul chemin pour faire entrer un texte dans une requête.
//! - à venir (P6-T1b) : budget journalier, faux modèle pour les tests, adaptateur compatible OpenAI.

pub mod llm;
pub mod redact;
