//! P4-T1a : article du centre d'aide (SPEC F-KB-2, F-KB-4), textes, états et numéros de version.

use domain::article::{
    ArticleBody, ArticleError, ArticleSlug, ArticleState, ArticleText, ArticleTitle, ArticleVersion, EditStep,
    PublishStep, displayable, may_cite,
};
use domain::authz::{self, AccountState, Principal};
use domain::richtext::is_web_address;
use domain::rights::{Extra, Extras};
use domain::role_rights::{self, RoleRights};
use domain::{AgentId, ArticleId, CollectionId, IdError, Role, limits};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Le tableau d'avant P2-T39 : l'agent n'a aucun droit réglable, l'administrateur les a tous. Refusé, ce serait celui de départ, et ces tests échoueraient.
fn strict() -> RoleRights {
    RoleRights::new(&[], &role_rights::ADJUSTABLE.map(|(right, _)| right)).unwrap_or(RoleRights::STARTING)
}

fn v(n: i64) -> R<ArticleVersion> {
    Ok(ArticleVersion::new(n)?)
}

/// Tous les états, avec et sans version visible du public.
fn states() -> R<[ArticleState; 6]> {
    let live = Some(v(3)?);
    Ok([
        ArticleState::Draft { live: None },
        ArticleState::Draft { live },
        ArticleState::Review { live: None },
        ArticleState::Review { live },
        ArticleState::Published { live: v(3)? },
        ArticleState::Archived,
    ])
}

/// Machine à états, table écrite à la main d'après SPEC F-KB-2 : `None` = geste refusé, état inchangé.
#[test]
fn ac_p4_t1a_state_machine_exhaustive() -> R {
    let [draft, draft_live, review, review_live, published, archived] = states()?;
    let next = v(4)?;
    let new = ArticleState::Published { live: next };
    // (état, écrire, relecture, retour, publier, dépublier, archiver, restaurer)
    let table = [
        (draft, [Some(draft), Some(review), None, None, None, Some(archived), None]),
        (draft_live, [Some(draft_live), Some(review_live), None, None, Some(draft), Some(archived), None]),
        (review, [Some(draft), None, Some(draft), Some(new), None, Some(archived), None]),
        (review_live, [Some(draft_live), None, Some(draft_live), Some(new), Some(draft), Some(archived), None]),
        (published, [Some(draft_live), None, None, None, Some(draft), Some(archived), None]),
        (archived, [None, None, None, None, None, None, Some(draft)]),
    ];
    for (state, expected) in table {
        let got = [
            state.revised(),
            state.edit_step(EditStep::Submit),
            state.edit_step(EditStep::SendBack),
            state.published(next),
            state.publish_step(PublishStep::Unpublish),
            state.publish_step(PublishStep::Archive),
            state.publish_step(PublishStep::Restore),
        ];
        assert_eq!(got, expected.map(|to| to.ok_or(ArticleError::State)), "{state:?}");
    }
    Ok(())
}

/// Le public ne voit que la version désignée : pendant qu'on corrige un article publié, jamais une fois archivé.
#[test]
fn ac_p4_t1a_live_version_by_state() -> R {
    let live = Some(v(3)?);
    assert_eq!(states()?.map(ArticleState::live), [None, live, None, live, live, None]);
    for state in states()? {
        assert_eq!(ArticleState::from_parts(state.status(), state.live()), Ok(state));
    }
    for (status, live) in [("published", None), ("archived", live), ("Draft", None), ("", None)] {
        assert_eq!(ArticleState::from_parts(status, live), Err(ArticleError::Stored), "{status}");
    }
    Ok(())
}

/// Un numéro de version ne recule ni ne se répète ; il part de 1 et tient dans la colonne.
#[test]
fn ac_p4_t1a_version_numbers_only_grow() -> R {
    assert_eq!(ArticleVersion::after(None)?.get(), 1);
    assert_eq!(ArticleVersion::after(Some(v(3)?))?, v(4)?);
    assert_eq!(v(4)?.get(), 4);
    let max = i64::from(i32::MAX);
    assert_eq!(ArticleVersion::after(Some(v(max)?)), Err(ArticleError::Version));
    for wrong in [i64::MIN, -1, 0, max + 1] {
        assert_eq!(ArticleVersion::new(wrong), Err(ArticleError::Version), "{wrong}");
    }
    let review = ArticleState::Review { live: Some(v(3)?) };
    for old in [1, 2, 3] {
        assert_eq!(review.published(v(old)?), Err(ArticleError::Version), "{old}");
    }
    Ok(())
}

/// Une traduction cite la dernière version publiée de l'original, ou garde celle qu'elle citait (elle reste alors
/// signalée) ; jamais une autre.
#[test]
fn ac_p4_t1a_translation_source_rule() -> R {
    let (one, two, three) = (v(1)?, v(2)?, v(3)?);
    assert!(may_cite(one, None, Some(one)));
    assert!(may_cite(three, Some(one), Some(three)) && may_cite(one, Some(one), Some(three)));
    assert!(!may_cite(two, Some(one), Some(three)) && !may_cite(two, None, Some(three)));
    assert!(!may_cite(one, None, None));
    Ok(())
}

#[test]
fn ac_p4_t1a_title_rules() -> R {
    assert_eq!(ArticleTitle::parse("  Changer l'heure \n")?.as_str(), "Changer l'heure");
    let max = "é".repeat(limits::ARTICLE_TITLE_MAX_CHARS);
    assert_eq!(ArticleTitle::parse(&max)?.as_str(), max);
    for wrong in ["", " \n", "a\nb", "a\tb", "a\u{202E}b", &format!("{max}a")] {
        assert_eq!(ArticleTitle::parse(wrong), Err(ArticleError::Title), "{wrong:?}");
    }
    Ok(())
}

/// Le Markdown est gardé tel quel (fins de ligne ramenées à `\n`). Un émoji et les liants du persan passent, un signe de
/// direction forcée ou de contrôle est refusé, jamais retiré en silence.
#[test]
fn ac_p4_t1a_body_rules() -> R {
    assert_eq!(ArticleBody::parse("# A\r\n\r\n- b\t\n")?.as_str(), "# A\n\n- b\t\n");
    for fine in ["Attention ⚠\u{FE0F}", "می\u{200C}خواهم", "👨\u{200D}👩", "مسجد\u{200F} (A)\u{200E}"]
    {
        assert_eq!(ArticleBody::parse(fine)?.as_str(), fine);
    }
    let max = "a".repeat(limits::ARTICLE_BODY_MAX_BYTES);
    assert!(ArticleBody::parse(&max).is_ok());
    for (wrong, error) in [
        (" \n\t", ArticleError::EmptyBody),
        (&format!("{max}a"), ArticleError::TooLong),
        ("a\u{202E}b", ArticleError::ForbiddenChar),
        ("a\u{2066}b", ArticleError::ForbiddenChar),
        ("a\u{0}b", ArticleError::ForbiddenChar),
        ("a\u{200B}b", ArticleError::ForbiddenChar),
        ("a\rb", ArticleError::ForbiddenChar),
    ] {
        assert_eq!(ArticleBody::parse(wrong), Err(error), "{:?}", wrong.get(..4));
    }
    Ok(())
}

#[test]
fn ac_p4_t1a_slug_rules() -> R {
    let max = "a".repeat(limits::ARTICLE_SLUG_MAX_BYTES);
    for fine in ["a", "changer-l-heure-2", &max] {
        assert_eq!(ArticleSlug::parse(fine)?.as_str(), fine);
    }
    for wrong in ["", "-a", "a-", "a--b", "A", "é", "a/b", "a.b", "a b", "..", &format!("{max}a")] {
        assert_eq!(ArticleSlug::parse(wrong), Err(ArticleError::Slug), "{wrong:?}");
    }
    Ok(())
}

#[test]
fn ac_p4_t1a_article_ids_typed() -> R {
    let text = "0190a8f0-0000-7000-8000-00000000000a";
    assert_eq!(ArticleId::parse(text)?.as_uuid().to_string(), text);
    assert_eq!(CollectionId::parse(text)?.as_uuid().to_string(), text);
    let nil = "00000000-0000-0000-0000-000000000000";
    assert_eq!((ArticleId::parse(nil), CollectionId::parse("x")), (Err(IdError::Nil), Err(IdError::Malformed)));
    Ok(())
}

/// SPEC §0 : D13 (`kb_edit`) écrit, D14 (`kb_publish`, exige D13) publie ; écrire ne permet jamais de publier.
#[test]
fn ac_p4_t1a_edit_and_publish_are_separate_rights() -> R {
    let id = AgentId::parse("0190a8f0-0000-7000-8000-00000000000a")?;
    let who =
        |role, extras: &[Extra]| Principal::new(id, role, (Extras::from_list(extras), strict()), AccountState::Active);
    let both = [Extra::EditHelpCenter, Extra::PublishHelpCenter];
    for (principal, edit, publish) in [
        (who(Role::Viewer, &[])?, false, false),
        (who(Role::Agent, &[])?, false, false),
        (who(Role::Agent, &[Extra::EditBot, Extra::PublishBot, Extra::SharedMacros])?, false, false),
        (who(Role::Agent, &[Extra::EditHelpCenter])?, true, false),
        (who(Role::Agent, &both)?, true, true),
        (who(Role::Admin, &[])?, true, true),
        (who(Role::Owner, &[])?, true, true),
    ] {
        let (can_edit, can_publish) =
            (authz::can_edit_help_center(&principal), authz::can_publish_help_center(&principal));
        assert_eq!(can_edit.map(|c| c.agent()).ok(), edit.then_some(id));
        assert_eq!(can_publish.map(|c| c.agent()).ok(), publish.then_some(id));
    }
    Ok(())
}

/// Un titre ou un texte qui n'affiche rien est refusé, même fait de caractères admis ailleurs.
#[test]
fn ac_p4_t1a_invisible_only_text_refused() {
    for blank in ["\u{200C}", "\u{200D}\u{200E} \u{200F}", "\u{FE0E}\u{FE0F}"] {
        assert_eq!(ArticleTitle::parse(blank), Err(ArticleError::Title), "{blank:?}");
        assert_eq!(ArticleBody::parse(blank), Err(ArticleError::EmptyBody), "{blank:?}");
    }
}

/// Un verset entièrement vocalisé passe, avec ses signes de pause et de fin de verset, en écriture composée ou
/// décomposée ; un empilement de signes au-delà de la limite reste refusé.
#[test]
fn ac_p4_t1a_vocalised_verse_accepted() -> R {
    for verse in [
        "صِرَٰطَ ٱلَّذِينَ أَنۡعَمۡتَ عَلَيۡهِمۡ غَيۡرِ ٱلۡمَغۡضُوبِ عَلَيۡهِمۡ وَلَا ٱلضَّآلِّينَ ۝",
        "ٱللَّهُ لَآ إِلَٰهَ إِلَّا هُوَ ٱلۡحَيُّ ٱلۡقَيُّومُۚ لَا تَأۡخُذُهُۥ سِنَةٞ وَلَا نَوۡمٞۚ",
        // Hamza écrite à part (forme décomposée), chadda, voyelle, petit alif.
        "\u{627}\u{654}\u{64E}\u{646}\u{652} \u{644}\u{651}\u{64E}\u{670}\u{6DA}",
    ] {
        assert_eq!(ArticleBody::parse(verse)?.as_str(), verse);
        assert_eq!(ArticleTitle::parse(verse)?.as_str(), verse);
    }
    let marks = |n: usize| format!("ل{}", "\u{64E}".repeat(n));
    assert!(ArticleBody::parse(&marks(limits::RESPONSE_MARKS_MAX)).is_ok());
    assert_eq!(ArticleBody::parse(&marks(limits::RESPONSE_MARKS_MAX + 1)), Err(ArticleError::ForbiddenChar));
    Ok(())
}

/// Le texte d'un article ne part pas au journal par un `{:?}`.
#[test]
fn ac_p4_t1a_debug_hides_text() -> R {
    let text = ArticleText { title: ArticleTitle::parse("Titre secret")?, body: ArticleBody::parse("corps secret")? };
    assert_eq!(format!("{:?}", text.body), "ArticleBody(12 octets)");
    assert_eq!(format!("{text:?}"), "ArticleText { .. }");
    Ok(())
}

#[test]
fn ac_p4_t1a_limits_exact() {
    assert_eq!(
        (limits::ARTICLE_TITLE_MAX_CHARS, limits::ARTICLE_BODY_MAX_BYTES, limits::ARTICLE_SLUG_MAX_BYTES),
        (150, 65_536, 80)
    );
    assert_eq!((limits::ARTICLE_LANGUAGES_MAX, limits::KB_COLLECTIONS_MAX), (30, 50));
    assert_eq!((limits::ARTICLE_HTML_MAX_DEPTH, limits::ARTICLE_HTML_MAX_BYTES), (32, 262_144));
    assert_eq!((limits::ARTICLE_ANCHOR_MAX_CHARS, limits::ARTICLE_VIDEO_START_MAX_SECONDS), (80, 24 * 3_600));
    assert_eq!((limits::ARTICLES_MAX, limits::ARTICLE_VERSIONS_MAX), (2_000, 1_000));
}

/// Ce que le rendu laisse afficher (P4-T1d) : les mêmes caractères que ceux admis à l'écriture.
#[test]
fn ac_p4_t1d_displayable_matches_what_can_be_written() {
    for c in ['a', 'ش', 'é', '\n', '\t', '۝', '\u{200C}', '\u{200F}', '\u{FE0F}', '😀'] {
        assert!(displayable(c), "{c:?}");
        assert!(ArticleBody::parse(&format!("❤{c}a")).is_ok(), "{c:?}");
    }
    for c in ['\u{202E}', '\u{2066}', '\u{200B}', '\0', '\r', '\u{AD}', '\u{FEFF}', '\u{E000}'] {
        assert!(!displayable(c), "{c:?}");
        assert!(ArticleBody::parse(&format!("❤{c}a")).is_err(), "{c:?}");
    }
}

#[test]
fn ac_p4_t1d_web_address_is_whole() {
    for url in [
        "https://exemple.org",
        "https://exemple.org/a?b=c#d",
        "https://exemple.org/fin.",
        "https://exemple.org/a)!",
        "http://exemple.org",
    ] {
        assert!(is_web_address(url), "{url}");
    }
    for url in [
        "",
        "exemple.org",
        "https://exemple.org b",
        "https://exemple.org/\u{202E}",
        "https://exemple.org/\u{A0}",
        "https://exemple.org/\"",
        "https://a@b.org",
        " https://b.org",
    ] {
        assert!(!is_web_address(url), "{url}");
    }
}

/// P4-T5 (F-KB-3) : en ligne et relu à la limite ou avant, à la microseconde près. Hors ligne, jamais daté ou sans
/// limite (P2-T40a, « jamais »), rien à rappeler.
#[test]
fn ac_p4_t5_review_due_after_six_months() -> R {
    use domain::Timestamp;
    use domain::article::review_due;
    const SEEN: i64 = 1_796_000_000_000_000;
    let at = Timestamp::from_unix_micros;
    let live = Some(v(1)?);
    let seen = Some(at(SEEN)?);
    let (due, before) = (Some(at(SEEN)?), Some(at(SEEN - 1)?));
    for state in [ArticleState::Published { live: v(1)? }, ArticleState::Draft { live }, ArticleState::Review { live }]
    {
        assert!(!review_due(state, seen, before), "{state:?}");
        assert!(review_due(state, seen, due), "{state:?}");
        assert!(!review_due(state, None, due), "{state:?}");
        assert!(!review_due(state, seen, None), "{state:?}");
    }
    for state in [ArticleState::Draft { live: None }, ArticleState::Review { live: None }, ArticleState::Archived] {
        assert!(!review_due(state, seen, due), "{state:?}");
    }
    Ok(())
}

/// P4-T5 : un rappel au plus par 30 jours.
#[test]
fn ac_p4_t5_review_delays_are_those_decided() {
    assert_eq!(limits::KB_REVIEW_REMINDER_EVERY.as_secs(), 30 * 86_400);
}
