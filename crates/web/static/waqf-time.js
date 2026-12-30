// Heures d'une conversation dans le fuseau du navigateur (P1-T19b) : le serveur ne connaît pas ce fuseau et écrit
// l'heure UTC, qui reste affichée sans script. Ici, chaque heure et chaque séparateur de jour sont recalculés à partir
// de l'attribut `datetime` des messages. Relancé quand la page est relue sans rechargement (P1-T20c) : la fusion de
// `#main` remet le texte du serveur (heures UTC et séparateurs).
"use strict";
// Journal d'audit (P2-T24), fin prévue d'un incident (P4-T4d) : date et heure du navigateur, partout où une page le demande.
const localTimes = () => {
  for (const time of document.querySelectorAll("time[data-local][datetime]")) {
    const at = new Date(time.dateTime);
    if (Number.isNaN(at.getTime())) continue;
    const local = `${document.documentElement.lang || "fr"}-u-nu-latn`;
    time.textContent = new Intl.DateTimeFormat(local, { dateStyle: "medium", timeStyle: "short", hourCycle: "h23" }).format(at);
    time.removeAttribute("dir"); // la date suit maintenant la langue de la page
  }
};
const localize = () => {
  // Heures calmes (P2-T12f2) : tant qu'aucun fuseau n'est enregistré, celui du navigateur est proposé, s'il est dans la liste.
  const zone = document.querySelector("select[data-local-zone]");
  // Chrome donne encore l'ancien nom de quelques villes, que PostgreSQL n'a plus.
  const renamed = { "Asia/Calcutta": "Asia/Kolkata", "Asia/Saigon": "Asia/Ho_Chi_Minh", "Asia/Katmandu": "Asia/Kathmandu", "Asia/Rangoon": "Asia/Yangon", "Europe/Kiev": "Europe/Kyiv", "America/Buenos_Aires": "America/Argentina/Buenos_Aires", "Africa/Asmera": "Africa/Asmara", "Atlantic/Faeroe": "Atlantic/Faroe" };
  const named = new Intl.DateTimeFormat().resolvedOptions().timeZone;
  const here = renamed[named] || named;
  if (zone && !zone.value && Array.from(zone.options).some((option) => option.value === here)) zone.value = here;
  localTimes();
  const thread = document.querySelector(".thread");
  if (!thread) return;
  const locale = `${document.documentElement.lang || "fr"}-u-nu-latn`;
  const hour = new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  const full = new Intl.DateTimeFormat(locale, { dateStyle: "long", timeStyle: "short", hourCycle: "h23" });
  const date = new Intl.DateTimeFormat(locale, { dateStyle: "long" });
  const brief = new Intl.DateTimeFormat(locale, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  const dayOf = (at) => `${at.getFullYear()}-${at.getMonth()}-${at.getDate()}`;
  const today = dayOf(new Date());
  const separators = Array.from(thread.querySelectorAll(".day"));
  const model = separators[0];
  // Messages et événements (P2-T30), dans l'ordre de la page.
  const entries = Array.from(thread.querySelectorAll(".message, .change"), (message) => {
    const time = message.querySelector(".message-meta time[datetime], :scope > time[datetime]");
    return { message, time, at: new Date(time ? time.dateTime : NaN) };
  });
  // Une heure illisible : on garde tout l'affichage du serveur.
  if (entries.some((entry) => Number.isNaN(entry.at.getTime()))) return;
  let previous = "";
  let group = null;
  let groupDay = "";
  let exchange;
  for (const { message, time, at } of entries) {
    // Chaque échange (P1-T23b) redonne son premier jour sous son titre.
    if (message.closest(".avant-demande") !== exchange) previous = "";
    exchange = message.closest(".avant-demande");
    time.textContent = hour.format(at);
    time.title = full.format(at);
    const day = dayOf(at);
    // Groupe replié : son premier jour se lit au-dessus de lui, et ce qui le suit redonne le sien s'il diffère.
    const fold = message.closest(".changes");
    if (group && fold !== group) previous = groupDay;
    const opens = fold && fold !== group;
    if (opens) groupDay = day;
    group = fold;
    if (day !== previous && model) {
      const separator = model.cloneNode(true);
      separator.textContent = day === today ? thread.dataset.today : date.format(at);
      (opens ? fold : message).before(separator);
      message.classList.remove("message-grouped"); // premier message de son jour : il montre son auteur
    }
    previous = day;
  }
  for (const separator of separators) separator.remove();
  for (const time of thread.querySelectorAll(".change bdi time[datetime]")) {
    const at = new Date(time.dateTime);
    if (!Number.isNaN(at.getTime())) time.textContent = brief.format(at);
  }
  // Fin de la pause d'une demande reportée (P1-T20b) : date et heure du navigateur.
  const until = document.querySelector(".snoozed-until time[datetime]");
  const end = new Date(until ? until.dateTime : NaN);
  if (until && !Number.isNaN(end.getTime())) {
    until.textContent = brief.format(end);
    until.title = full.format(end);
  }
};
document.addEventListener("DOMContentLoaded", localize);
document.addEventListener("htmx:after:swap", (event) => {
  const target = event.detail?.ctx?.target;
  if (target?.id === "main" || target?.matches?.(".entree, .avant-plus")) localize();
  if (target?.id === "volet") localTimes();
});
