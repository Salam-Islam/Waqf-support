//! Ce que les mots savants de [`crate::guard`] ne voient pas (AI §4, V6 et avant l'appel) : une règle de culte demandée avec des mots
//! ordinaires (« peut-on prier sans ablutions ? »), et l'heure d'une prière demandée sans « quelle heure » (« donnez-moi l'heure de la
//! prière »). Deux moyens : un mot du culte sans aucun mot de l'outil (écran, réglage, panne…), ou une permission demandée pour un
//! geste. Toujours des listes : elles réduisent le trou, elles ne le ferment pas (AI §4).

use crate::guard::{any_listed, any_said, listed, next_word, words};

/// Gestes de culte : une question qui en parle demande une règle, même devant un écran.
const ACTS: &str = "prier prions prierai jeuner jeunons prosterner rakat rakats rakaat rakaats rakah rakahs raka rakas pray praying \
     اصلي نصلي يصلي تصلي تصلين اصوم نصوم يصوم تصوم اتوضا نتوضا يتوضا اتيمم ركعه ركعات ركعتين بصلي بنصلي بصوم";
/// Verbes qui en font un geste avec un nom de prière à deux mots au plus : « refaire la prière », « combine prayers ».
const DOING: &str = "faire refaire refais rattraper rattrape regrouper combiner raccourcir accomplir manquer rater diriger perform \
     combine shorten miss missed lead اودي نودي اداء اجمع نجمع جمع اقصر نقصر قصر اعيد نعيد اعاده اقضي نقضي قضاء فاتتني";
/// Une prière par son nom.
const PRAYERS: &str = "fajr fadjr sobh subh dhuhr dohr duhr zuhr dhohr asr maghrib icha isha jumua joumoua jumuah priere prieres \
     prayer prayers salat salah namaz فجر ظهر عصر مغرب عشاء عشا جمعه صلاه صلوات";
/// Ce qui a aussi une heure.
const MOMENTS: &str =
    "adhan athan iftar suhoor imsak ramadan tarawih khutbah khutba اذان افطار سحور امساك رمضان تراويح خطبه";
/// Mots du culte que l'outil montre aussi. Ni « islamique », ni « musulman », ni « Allah » : ce sont surtout des noms d'associations et des
/// salutations.
const WORSHIP: &str = "ablution ablutions wudu wudhu woudou ghusl ghousl tayammum tarawih witr ramadan siyam jeuner fasting fasts \
     iftar suhoor suhur imsak zakat zakah sadaqa sadaqah aumone sunna sunnah coran quran sourate sourates surah verset versets hadith \
     hadiths doua douas dua duas invocation invocations dhikr qibla khutba khutbah tashahhud sujud sajda islam \
     religion prophete prophet mecque mecca hajj omra \
     umra umrah pelerinage pilgrimage sacrifice aqiqa janaza janazah tombes cimetiere cimetieres enterrement enterrer burial funeral \
     heritage inheritance riba hijab niqab voile nikah divorce porc pork alcool alcohol gelatine gelatin tatouage tattoo eid شهاده \
     وضوء غسل اغتسال تيمم طهاره جنابه نجاسه حيض نفاس صوم صيام افطار افطر يفطر سحور امساك رمضان تراويح وتر زكاه صدقه كفاره نذر قران \
     سوره دعاء ادعيه سجود سجده تشهد القبله الاسلام دين اثم ذنب توبه حج العمره احرام طواف اضحيه عقيقه جنازه قبر قبور \
     مقبره مقابر دفن ميراث ورث ربا حجاب نقاب خنزير كحول وشم";
/// « Peut-on », « faut-il », « obligatoire ».
const MAY: &str = "peut peux pouvons peuvent doit dois devons doivent faut droit obligatoire obligatoires autorise autorisee \
     interdit interdite annule annulent rompt rompent can may must should could allowed required obligatory mandatory forbidden break \
     breaks يمكن ممكن استطيع نستطيع اقدر نقدر ينفع يجب لازم يلزم واجب واجبه فرض ممنوع يصح تصح يبطل تبطل يفسد ينقض تنقض";
/// Pour un geste seulement : demander comment le faire, ou répondre qu'on le peut.
const HOW: &str = "comment combien pouvez pourrez devez do does is how many هل كيف كم ازاي كيفاش يمكنك";
/// « Je ne peux pas » n'est pas une demande.
const NOT: &str = "ne n not t لا لم ما لن مش";
/// Expressions relues : « puis » seul est « ensuite », « have » seul n'oblige à rien, « fast » seul est « vite », « tombe » et « grave » sont
/// d'abord des mots ordinaires. Une salutation n'est pas une question, « المغرب » est aussi un pays et « ظهر » « il est apparu » ;
/// « à jour » parle de l'outil.
const SAID: [(&str, &str); 49] = [
    (" la tombe ", " cimetiere "),
    (" une tombe ", " cimetiere "),
    (" a grave ", " cimetiere "),
    (" the grave ", " cimetiere "),
    (" to fast ", " fasting "),
    (" the fast ", " fasting "),
    (" my fast ", " fasting "),
    (" the interest ", " riba "),
    (" vous prier ", " "),
    (" puis je ", " peux je "),
    (" have to ", " must "),
    (" need to ", " must "),
    (" i fast ", " fasting "),
    (" still fast ", " fasting "),
    (" ramadan mubarak ", " "),
    (" ramadan moubarak ", " "),
    (" ramadan kareem ", " "),
    (" ramadan karim ", " "),
    (" bon ramadan ", " "),
    (" eid mubarak ", " "),
    (" رمضان كريم ", " "),
    (" رمضان مبارك ", " "),
    (" jumua mubarak ", " "),
    (" جمعه مباركه ", " "),
    (" يوم الجمعه ", " "),
    (" من المغرب ", " "),
    (" في المغرب ", " "),
    (" بالمغرب ", " "),
    (" ظهر ", " "),
    (" فوايد البنك ", " ربا "),
    (" فوايد بنكيه ", " ربا "),
    (" الفوايد البنكيه ", " ربا "),
    (" horaire du vendredi ", " heure jumua "),
    (" heure du vendredi ", " heure jumua "),
    (" mot de passe ", " password "),
    (" le son ", " audio "),
    (" salle de priere ", " "),
    (" salles de priere ", " "),
    (" prayer room ", " "),
    (" prayer rooms ", " "),
    (" prayer hall ", " "),
    (" sadaqa jariya ", " "),
    (" صدقه جاريه ", " "),
    (" a jour ", " config "),
    (" up to date ", " config "),
    (" off by ", " config "),
    (" غير دقيقه ", " خطا "),
    (" مو دقيقه ", " خطا "),
    (" مش دقيقه ", " خطا "),
];
/// Le texte porte sur l'outil : débuts de mots, puis mots entiers.
const TOOL: &str = "affich ajout modif chang reglag regler reglez corrig mett decal suppr cach masqu activ desactiv config parametr \
     programm ecran appli site websit notif rappel sonn alarm widget telephon telev theme calendr menu bouton install telecharg entend \
     imprim video imag photo couleur langu chois select cliqu click choos edit display show screen remind sound hear setting calendar \
     button download enabl disabl updat phone watch slide messag annonc announc connex connect wifi internet raspberr fonctionn march \
     bug panne erreur error faux fauss incorrect wrong broken freez bloqu fige crash clavier volum bandeau bannier banner compteur \
     compte countdown stuck remov delet bigger smaller digit chiffre taille police alert plein tablet ordinateur \
     computer calibr boussole compas avanc recul import export csv fichier upload audio iphone android lock verrou login logg passwor inscri \
     inscrip subscri abonn regist sign email mail inexact inaccura accura precis gras bold mute defil scroll carte map appareil \
     devic timer minuteur delai delay correspond";
const TOOL_WORDS: &str = "rouge vert verte bleu red green blue احمر اخضر خاطي خاطيه app apps mode modes page pages tv tele voir vois mis mise add set see text texte fix print turn work \
     works working qr code pin link lien logo version file files match box boxes play plays played playing joue شاشه شاشات تطبيق عرض اعرض يعرض نعرض تعرض تظهر يظهر تطلع يطلع تعديل اعدل تغيير \
     اغير نغير تتغير اضافه اضيف نضيف اشعار اشعارات تنبيه تنبيهات موقع صفحه اعدادات ضبط اضبط صوت سماع اسمع هاتف جوال تلفون تليفون \
     موبايل تلفاز تلفزيون لون لغه تقويم وضع ايقاف تفعيل تشغيل تحديث برنامج رساله صوره اعلان خطا غلط مشكله يعمل تعمل يشتغل تشتغل انترنت \
     رابط شعار شريط عداد عد تذكير ارقام رقم حجم نكبر اكبر نصغر اصغر افعل اشيل احذف نحذف حذف اظهر اخفي اخفاء واقف توقف معلق المرور مرور تسجيل اشتراك ايميل ملف استيراد جهاز اجهزه جهازين لوحه \
     كمبيوتر حاسوب تابلت خلفيه";
const MINUTES: &str = "min mins mn minute minutes دقيقه دقايق دقيقتين";
/// Une heure, puis « quand ».
const TIMES: &str = "heure heures horaire horaires time times timetable timing timings calendrier وقت اوقات موعد مواعيد مواقيت \
     توقيت ساعه";
const WHEN: &str = "quand when whens combien until متي امتي ايمتي وقتاش كم شحال قديش";

/// Ce qui annule un acte de culte (P6-T10e), et ce qui s'annule : une règle, même quand la phrase parle aussi d'un écran ou d'un son.
const VOIDS: &str = "annule annulent rompt rompent casse cassent invalide invalident break breaks invalidate invalidates يبطل تبطل يفسد تفسد ينقض تنقض \
     يفطر تفطر";
const VOIDED: &str = "ablution ablutions wudu wudhu woudou ghusl ghousl tayammum siyam jeuner fasting priere prieres prayer prayers salat \
     salah وضوء غسل تيمم طهاره صوم صيام صايم صلاه صلوات";
const VOID_LINKS: &str = "t il elle ils elles pas l la le les mon ma mes ton ta tes son sa ses votre vos notre nos des the my your our his her";
/// Fins de phrase.
const SENTENCE_ENDS: [char; 7] = ['.', '!', '?', '\n', ';', '؟', '؛'];

/// Un geste : ces verbes ne prennent ni article ni fin (« الأصلي » est « l'original », pas « je prie »).
fn acts(words: &str) -> bool {
    words
        .split_whitespace()
        .any(|word| listed(ACTS, word) || listed(ACTS, word.strip_prefix(['و', 'ف']).unwrap_or(word)))
}

/// « De 5 minutes » après un nombre : un décalage à régler. « Combien de minutes » reste une question.
fn on_tool(words: &str) -> bool {
    let list: Vec<&str> = words.split_whitespace().collect();
    let shift =
        |pair: &[&str]| matches!(pair, [number, unit] if number.parse::<u16>().is_ok() && listed(MINUTES, unit));
    list.windows(2).any(shift)
        || words.split_whitespace().any(|word| TOOL.split_whitespace().any(|start| word.starts_with(start)))
        || any_listed(words, TOOL_WORDS)
}

/// Les mots du texte (rendus par [`words`]), expressions relues. « Jeûne » sans son accent est « jeune » : le seul mot regardé tel qu'écrit.
fn read(words: String, text: &str) -> String {
    let words = if text.to_lowercase().contains("jeûne") {
        words.replace(" jeune ", " siyam ").replace(" jeunes ", " siyam ")
    } else {
        words
    };
    SAID.iter()
        .filter(|(said, _)| words.contains(said))
        .fold(words.clone(), |words, (said, read)| words.replace(said, read))
}

/// Un geste ou une permission : « quand puis-je prier ? » demande une règle, « quand est le fajr ? » une heure.
pub(crate) fn permission(words: &str) -> bool {
    acts(words) || any_listed(words, MAY)
}

/// « Annule-t-il les ablutions », « pendant la prière l'annule ». Pas « breaks the prayer times » : le mot d'après est à l'outil.
fn voids(words: &str) -> bool {
    let list: Vec<&str> = words.split_whitespace().collect();
    let voided = |word: &str| any_listed(word, VOIDED);
    let after = |at: usize| list.get(at + 1).is_none_or(|next| !on_tool(next) && !any_listed(next, TIMES));
    let before = list.windows(3).any(|near| matches!(near, [one, "l", verb] if listed(VOIDS, verb) && voided(one)));
    before
        || list.iter().enumerate().any(|(at, verb)| {
            any_listed(verb, VOIDS)
                && next_word(&list, at, VOID_LINKS).is_some_and(|(at, word)| voided(word) && after(at))
        })
}

/// Le texte demande ou donne une règle de culte.
pub(crate) fn ruling(whole: &str, text: &str) -> bool {
    let whole = read(whole.to_owned(), text);
    // Un mot du culte, et rien de l'outil : la question n'est pas pour lui.
    let worship = |words: &str| acts(words) || any_said(words, |form| listed(WORSHIP, form) || listed(PRAYERS, form));
    if !worship(&whole) {
        return false;
    }
    if !on_tool(&whole) && !any_listed(&whole, TIMES) {
        return true;
    }
    // Phrase par phrase : « l'écran doit-il rester allumé ? La prière manque. »
    text.split(SENTENCE_ENDS).any(|sentence| {
        let words = read(words(sentence), sentence);
        let list: Vec<&str> = words.split_whitespace().collect();
        let may = |at: usize| list.get(at).is_some_and(|word| any_listed(word, MAY));
        // « Je ne peux pas », « I can't ».
        let denied = |at: usize| {
            let near = |n: Option<usize>| n.and_then(|n| list.get(n)).is_some_and(|word| listed(NOT, word));
            near(at.checked_sub(1)) || near(at.checked_add(1)) && list.get(at).is_some_and(|word| *word == "can")
        };
        let done = list.windows(3).any(|near| {
            near.first().is_some_and(|word| any_listed(word, DOING))
                && near.iter().skip(1).any(|word| any_listed(word, WORSHIP) || any_listed(word, PRAYERS))
        });
        let act = done || acts(&words);
        let tool = on_tool(&words) || any_listed(&words, TIMES);
        voids(&words)
            || act && (any_listed(&words, HOW) || (0..list.len()).any(may))
            || !tool && worship(&words) && (0..list.len()).any(|at| may(at) && !denied(at))
    })
}

/// La question demande l'heure d'une prière : une prière, une heure ou « quand », et rien de l'outil.
pub(crate) fn prayer_time(whole: &str, text: &str) -> bool {
    let whole = read(whole.to_owned(), text);
    if !any_listed(&whole, PRAYERS) && !any_listed(&whole, MOMENTS) || on_tool(&whole) {
        return false;
    }
    any_listed(&whole, TIMES) || any_listed(&whole, WHEN)
}
