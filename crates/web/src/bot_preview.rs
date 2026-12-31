//! Aperçu du bot pour l'équipe (P5-T5b, BOT §9 et §17) : `GET /bot/preview?flow=&lang=` (et `version=example`), dans un cadre isolé à côté du canevas.
//! `flow=visitor` (P5-T5e, `bot_site`) : le parcours que suivrait un visiteur de l'accueil d'un site, dans la langue demandée.
//! Mêmes écrans, même gabarit et même script que la page publique (`bot_page`), calculés sur les changements en attente. Le
//! cadre est une origine à part (`sandbox` sans `allow-same-origin`, ici et dans la page) : ni la page de l'éditeur, ni la
//! session, ni un appel à l'outil ne lui sont ouverts ; il ne crée rien et ne compte rien. Les images encore privées lui sont
//! donc écrites dans la page.

use askama::Template;
use axum::extract::State;
use axum::http::header::{CONTENT_SECURITY_POLICY, REFERRER_POLICY};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use data_encoding::BASE64;
use domain::authz::{CanFollowBot, can_follow_bot};
use domain::bot::Label;
use domain::bot::graph::walk::Visit;
use domain::bot::graph::{BlockId, Channel, FlowId, Graph, Said, Screens, ScreensError, VisitPage};
use domain::response::AllowedLinks;
use domain::{ArticleImageId, Locale, ResponseId, limits};
use kb::bot_format::{GraphExchange, read_graph};
use store::bot_review::check_draft;

use crate::bot_canvas::Reader;
use crate::bot_names::{Cited, ReadError};
use crate::bot_page::{Asked, EXAMPLE, LANGUAGES, Met, Page, Pictures, Sizes, meets, offered, spoken};
use crate::frame::OwnPolicy;
use crate::session::{Framed, Signed};
use crate::{AppState, assets, bot_cards, i18n, no_store, render};

/// `script-src 'self'` désigne l'adresse de la page, pas son origine isolée. Aucun `connect-src` : rien ne s'appelle.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; img-src data:; base-uri 'none'; \
     form-action 'none'; upgrade-insecure-requests; require-trusted-types-for 'script'; trusted-types 'none'; \
     frame-ancestors 'self'; sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox";

/// Une langue que la page publique sait parler : celle qui est demandée, sinon celle de l'écran, sinon le français.
pub(crate) fn language(asked: Option<&str>, screen: &str) -> &'static str {
    let known = |code: &str| LANGUAGES.iter().map(|(known, ..)| *known).find(|known| *known == code);
    asked.and_then(known).or_else(|| known(screen)).unwrap_or("fr")
}

/// Le parcours ne se montre pas dans cette langue : pourquoi, dans la langue de l'équipe.
#[derive(Template)]
#[template(path = "bot_preview_refused.html")]
struct Refused<'a> {
    tr: i18n::Tr<'a>,
    why: String,
}

/// Le parcours à montrer.
enum Wanted {
    Flow(FlowId),
    /// Celui d'un visiteur, parmi les langues que le bot lui parlera (`bot_page::spoken`) : il dépend de la sienne.
    Visitor(Vec<Locale>),
}

impl Wanted {
    fn read(asked: &str) -> Option<Self> {
        if asked == "visitor" {
            return Some(Self::Visitor(Vec::new()));
        }
        FlowId::new(asked.parse().ok()?).ok().map(Self::Flow)
    }

    fn flow(&self, graph: &Graph, locale: Locale) -> Option<FlowId> {
        match self {
            Self::Flow(id) => graph.flows().iter().any(|flow| flow.id == *id).then_some(*id),
            Self::Visitor(served) => {
                let visit = Visit { channel: Channel::Site, page: VisitPage::read("/"), locale };
                if let Met::Flow(flow) = meets(graph, served, &visit) { Some(flow.id) } else { None }
            }
        }
    }
}

struct Read {
    exchange: GraphExchange,
    cited: Cited,
}

/// `None` : bot vide. L'exemple ne remplace jamais le vrai bot : il se demande.
async fn read(state: &AppState, cap: &CanFollowBot, example: bool) -> Result<Option<Read>, ReadError> {
    if example {
        let exchange = read_graph(EXAMPLE, &AllowedLinks::default(), &Label::parse("Exemple")?)?;
        return Ok(Some(Read { exchange, cited: Cited::default() }));
    }
    let mut conn = state.pool.acquire().await?;
    let Some(exchange) = store::bot_preview::draft(&mut conn, cap).await? else { return Ok(None) };
    let ids: Vec<ResponseId> = exchange.responses().iter().map(|response| response.id).collect();
    let cited = Cited::read(&mut conn, &ids, &[exchange.draft().graph()]).await?;
    Ok(Some(Read { exchange, cited }))
}

/// Les langues que le bot servira une fois ces changements mis en ligne ; toutes celles de la page s'il ne l'a jamais été.
async fn served(state: &AppState, cap: &CanFollowBot, example: bool) -> Result<Vec<Locale>, ReadError> {
    let first: Vec<Locale> = LANGUAGES.iter().filter_map(|(code, ..)| Locale::parse(code).ok()).collect();
    if example {
        return Ok(first);
    }
    let mut conn = state.pool.acquire().await?;
    let links = state.links(&mut conn).await?;
    let checked = check_draft(&mut conn, cap, &first, &links).await?;
    Ok(checked.map(|checked| checked.languages).unwrap_or_default())
}

/// Les images de ces écrans, écrites dans la page tant qu'elles tiennent dans `BOT_PREVIEW_IMAGES_MAX_BYTES`.
async fn pictures(state: &AppState, cap: &CanFollowBot, screens: &Screens) -> Result<(Pictures, Sizes), ReadError> {
    let said = screens.views().iter().flat_map(|view| &view.said);
    let ids: Vec<ArticleImageId> =
        said.filter_map(|said| if let Said::Image(id, _) = said { Some(*id) } else { None }).collect();
    let (mut pictures, mut sizes) = (Pictures::new(), Sizes::new());
    if ids.is_empty() {
        return Ok((pictures, sizes));
    }
    let mut conn = state.pool.acquire().await?;
    for picture in store::bot_preview::pictures(&mut conn, cap, &ids, limits::BOT_PREVIEW_IMAGES_MAX_BYTES).await? {
        pictures.insert(picture.id, format!("data:image/png;base64,{}", BASE64.encode(&picture.png)));
        sizes.insert(picture.id, (picture.width, picture.height));
    }
    Ok((pictures, sizes))
}

/// Sorte du bloc et début de ce qu'il dit, dans la langue de l'équipe.
fn named(graph: &Graph, id: BlockId, cited: Cited, tr: &i18n::Tr<'_>) -> String {
    let names = cited.names(tr);
    let mut blocks = graph.flows().iter().flat_map(|flow| flow.blocks.iter().map(move |block| (flow, block)));
    let Some((flow, block)) = blocks.find(|(_, block)| block.id == id) else { return String::new() };
    Reader::new(graph, flow.id, &names, tr).map(|reader| reader.title(block)).unwrap_or_default()
}

fn why(error: ScreensError, exchange: &GraphExchange, cited: Cited, tr: &i18n::Tr<'_>, lang: &str) -> String {
    let block = match error {
        ScreensError::NoFlow => return tr.msg("bot-preview-sub"),
        ScreensError::TooLarge => return tr.msg("bot-preview-large"),
        ScreensError::Unshowable(block) => block,
    };
    let graph = exchange.draft().graph();
    let answer = graph.flows().iter().flat_map(|flow| &flow.blocks).find(|kept| kept.id == block);
    let answer = answer.and_then(|block| block.kind.response());
    let hidden = |id| exchange.responses().iter().any(|response| response.id == id && response.texts.is_empty());
    let name = named(graph, block, cited, tr);
    // La réponse a peut-être un texte, que l'aperçu ne lit pas : archivée ou gardée pour l'équipe.
    if answer.is_some_and(hidden) {
        return format!("{} {name}", tr.msg("bot-preview-hidden"));
    }
    let language = LANGUAGES.iter().find(|(code, ..)| *code == lang).map_or("", |(.., name)| *name);
    format!("{} {name}", tr.with("bot-preview-missing", language))
}

fn closed(html: Response) -> Response {
    let mut response = no_store(html);
    let own = response.headers_mut();
    own.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    own.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    response.extensions_mut().insert(OwnPolicy);
    response
}

/// Une page sans parcours, dans la langue de l'équipe : le cadre n'est jamais vide sans raison.
fn refused(status: StatusCode, tr: i18n::Tr<'_>, why: String) -> Response {
    let mut response = closed(render(&Refused { tr, why }));
    *response.status_mut() = status;
    response
}

fn failed(error: &ReadError, tr: i18n::Tr<'_>) -> Response {
    tracing::error!(%error, "aperçu du bot : erreur");
    let why = tr.msg("bot-preview-failed");
    refused(StatusCode::INTERNAL_SERVER_ERROR, tr, why)
}

pub(crate) async fn page(
    State(state): State<AppState>,
    Framed(Signed { principal, .. }): Framed,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Ok(cap) = can_follow_bot(&principal) else { return StatusCode::NOT_FOUND.into_response() };
    let query = uri.query().unwrap_or_default().as_bytes();
    let find = |wanted: &str| url::form_urlencoded::parse(query).find(|(name, _)| name == wanted).map(|(_, v)| v);
    let team = state.i18n.negotiate(&headers);
    let mut lang = language(find("lang").as_deref(), team.lang());
    // Gardée jusqu'au bout : la page peut porter `BOT_PREVIEW_IMAGES_MAX_BYTES` d'images.
    let Ok(_slot) = state.bot_previews.try_acquire() else {
        let why = team.msg("bot-preview-busy");
        return refused(StatusCode::TOO_MANY_REQUESTS, team, why);
    };
    let example = find("version").as_deref() == Some("example");
    let mut wanted = find("flow").and_then(|flow| Wanted::read(&flow));
    let visitor = matches!(wanted, Some(Wanted::Visitor(_)));
    let Read { exchange, cited } = match read(&state, &cap, example).await {
        Ok(Some(read)) => read,
        Ok(None) => {
            let why = team.msg(if visitor { "canvas-empty" } else { "bot-preview-gone" });
            return refused(StatusCode::NOT_FOUND, team, why);
        }
        Err(error) => return failed(&error, team),
    };
    if let Some(Wanted::Visitor(known)) = &mut wanted {
        *known = match served(&state, &cap, example).await {
            Ok(served) => spoken(&served),
            Err(error) => return failed(&error, team),
        };
        // Le bot ne parle pas sa langue : comme un visiteur qui en choisit une autre, la première offerte.
        if let Some(first) = known.first().filter(|_| known.iter().all(|locale| locale.as_str() != lang)) {
            lang = language(Some(first.as_str()), lang);
        }
    }
    let shown = wanted.zip(Locale::parse(lang).ok()).and_then(|(wanted, locale)| {
        let flow = wanted.flow(exchange.draft().graph(), locale)?;
        Some((wanted, flow, locale))
    });
    let Some((wanted, flow, locale)) = shown else {
        if visitor {
            let why = team.msg("flows-who-form");
            return refused(StatusCode::OK, team, why);
        }
        let why = team.msg("bot-preview-gone");
        return refused(StatusCode::NOT_FOUND, team, why);
    };
    // La langue vient d'être choisie, ou un geste vient d'être fait : seule l'ouverture de l'éditeur la demande.
    let asks = find("ask").is_some();
    // Le calcul des écrans, hors du fil des requêtes comme sur la page publique.
    let compiled = tokio::task::spawn_blocking(move || {
        let screens = exchange.screens(flow, &locale);
        // Les langues où ce parcours se montre en entier. Le visiteur n'aura que celles, servies, que son déclencheur admet.
        let complete = |(code, ..): &(&'static str, _, _)| {
            let other = Locale::parse(code).ok()?;
            let shown = if other == locale {
                screens.is_ok()
            } else {
                exchange.screens(wanted.flow(exchange.draft().graph(), other)?, &other).is_ok()
            };
            shown.then_some(*code)
        };
        let spoken: Vec<&str> = LANGUAGES.iter().filter(|_| asks).filter_map(complete).collect();
        (exchange, screens, spoken)
    });
    let (exchange, screens, spoken) = match compiled.await {
        Ok(compiled) => compiled,
        Err(error) => return failed(&error.into(), team),
    };
    let screens = match screens {
        Ok(screens) => screens,
        Err(error) => {
            let why = why(error, &exchange, cited, &team, lang);
            return refused(StatusCode::OK, team, why);
        }
    };
    let (read, cards) = tokio::join!(pictures(&state, &cap, &screens), bot_cards::cards(&state, Some(&screens), lang));
    let (pictures, sizes) = match read {
        Ok(read) => read,
        Err(error) => return failed(&error, team),
    };
    let asked = Asked { page: None, channel: Channel::Site, demo: false };
    closed(render(&Page {
        tr: state.i18n.of_address(lang),
        languages: offered(&state.i18n, &asked, |code| spoken.contains(&code)),
        asked: &asked,
        screens: Some(&screens),
        mark: None,
        sizes: &sizes,
        cards: &cards,
        form: None,
        preview: Some(&pictures),
    }))
}

#[cfg(test)]
mod tests {
    use super::language;

    #[test]
    fn ac_p5_t5_preview_language() {
        for (asked, screen, shown) in
            [(Some("ar"), "fr", "ar"), (Some("de"), "en", "en"), (None, "ar", "ar"), (None, "de", "fr")]
        {
            assert_eq!(language(asked, screen), shown, "{asked:?}, {screen}");
        }
    }
}
