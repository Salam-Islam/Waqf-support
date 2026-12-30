//! Première page d'un PDF reçu (P1-T7b3), dessinée en pixels : ni script, ni lien, ni fichier joint, ni texte caché n'en sort.
//! Bibliothèque `hayro` (Rust pur, ADR 0015) ; même processus isolé que les images.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use domain::limits;
use hayro::hayro_interpret::{InterpreterSettings, InterpreterWarning};
use hayro::hayro_syntax::object::dict::keys::{
    CONTENTS, DESCENDANT_FONTS, FONT_DESC, FONT_FILE, FONT_FILE2, FONT_FILE3,
};
use hayro::hayro_syntax::object::{Array, Dict, Object};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use image::RgbaImage;

use crate::RenderError;

/// La page entière tient dans `RENDER_MAX_SIDE`, sur fond blanc. Un PDF à mot de passe n'est pas pris en charge, ni une page dont on
/// sait qu'un dessin, une image ou une police manque. `hayro` ne signale pas tout : l'écran dit que l'aperçu peut être incomplet.
pub(crate) fn first_page(content: &[u8]) -> Result<RgbaImage, RenderError> {
    let pdf = Pdf::new(content.to_vec()).map_err(|error| match error {
        LoadPdfError::Decryption(_) => RenderError::Unsupported,
        LoadPdfError::Invalid => RenderError::Corrupt,
    })?;
    let page = pdf.pages().first().ok_or(RenderError::Corrupt)?;
    if !drawing_is_readable(page) || pdf.objects().into_iter().any(|object| lacks_its_font(&object)) {
        return Err(RenderError::Unsupported);
    }
    let (width, height) = page.render_dimensions();
    let scale = limits::RENDER_MAX_SIDE as f32 / width.max(height);
    let size = PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE };
    let incomplete = Arc::new(AtomicBool::new(false));
    let drawn = render(page, &RenderCache::new(), &settings(&incomplete), &RenderSettings::default(), &size);
    if incomplete.load(Ordering::Relaxed) {
        return Err(RenderError::Unsupported);
    }
    let (width, height) = (u32::from(drawn.width()), u32::from(drawn.height()));
    // Une page si étroite qu'il n'en reste pas un pixel est refusée plus loin : un PNG vide ne s'écrit pas.
    RgbaImage::from_raw(width, height, drawn.data_as_u8_slice().to_vec()).ok_or(RenderError::Corrupt)
}

/// Le dessin de la page, en un ou plusieurs morceaux, se lit en entier ; sinon la page sortirait blanche ou coupée.
fn drawing_is_readable(page: &Page<'_>) -> bool {
    let contents = page.raw();
    match contents.get::<Array<'_>>(CONTENTS) {
        Some(parts) => parts
            .iter::<Object<'_>>()
            .all(|part| matches!(part, Object::Stream(stream) if stream.decoded_data().is_ok())),
        None => !contents.contains_key(CONTENTS) || page.page_stream().is_some(),
    }
}

/// Une police à grand jeu de caractères (arabe, chinois…) dont le fichier n'a que le nom : `hayro` la remplacerait par une police
/// latine, donc par des vides ou de fausses lettres. Une police latine absente, elle, est remplacée par une proche.
fn lacks_its_font(object: &Object<'_>) -> bool {
    let Object::Dict(font) = object else { return false };
    let Some(parts) = font.get::<Array<'_>>(DESCENDANT_FONTS) else { return false };
    let embedded = |part: Dict<'_>| {
        let descriptor = part.get::<Dict<'_>>(FONT_DESC).unwrap_or_default();
        [FONT_FILE, FONT_FILE2, FONT_FILE3].iter().any(|key| descriptor.contains_key(key))
    };
    !parts.iter::<Dict<'_>>().all(embedded)
}

/// Lève `incomplete` dès qu'une image ou une police n'a pas pu être dessinée. Une case décochée n'a souvent pas de dessin à elle :
/// cet avis-là ne dit pas qu'il manque quelque chose.
fn settings(incomplete: &Arc<AtomicBool>) -> InterpreterSettings {
    let incomplete = Arc::clone(incomplete);
    InterpreterSettings {
        warning_sink: Arc::new(move |warning| {
            if !matches!(warning, InterpreterWarning::UnresolvedAnnotationAppearance) {
                incomplete.store(true, Ordering::Relaxed);
            }
        }),
        ..InterpreterSettings::default()
    }
}
