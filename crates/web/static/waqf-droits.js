// Droits de chaque rôle (P2-T39) : les cases liées bougent ensemble, et la barre compte ce qui change. Sans ce script, le formulaire
// s'envoie quand même et le serveur dit la case qui manque.
"use strict";
{
  const form = document.getElementById("droits");
  // `heard` : la même chose que la barre, hors d'elle : un lecteur d'écran ne lit pas une zone qui vient d'apparaître.
  const [bar, count, note, heard] = ["droits-barre", "droits-compte", "droits-note", "droits-annonce"].map((id) => document.getElementById(id));
  const boxes = [...form.querySelectorAll('table input[type="checkbox"]')];
  const { wait, hours } = form.elements;
  const box = (role, value) => boxes.find((b) => b.name === role && b.value === value);
  const text = (b) => b.closest("tr").querySelector("th").firstChild.textContent.trim();
  const follow = (changed) => {
    const on = changed.checked;
    const moved = [changed];
    const said = [];
    const move = (other, words) => {
      if (!other || other.checked === on) return;
      other.checked = on;
      moved.push(other);
      said.push(words.replace("%", text(other)));
    };
    // Mettre en ligne exige de modifier : cocher l'un coche l'autre, décocher le second décoche le premier.
    if (on) move(box(changed.name, changed.dataset.needs), form.dataset.needs);
    else for (const b of boxes) if (b.name === changed.name && b.dataset.needs === changed.value) move(b, form.dataset.depends);
    // L'administrateur peut tout ce que peut l'agent.
    if ((changed.name === "agent") === on) {
      const twin = on ? "admin" : "agent";
      let other = false;
      for (const b of moved.map((m) => box(twin, m.value))) {
        if (b.checked === on) continue;
        b.checked = on;
        other = true;
      }
      if (other) said.push(on ? form.dataset.admin : form.dataset.agent);
    }
    note.textContent = said.join(" ");
  };
  const refresh = () => {
    const changed = boxes.filter((b) => b.checked !== "was" in b.dataset).length;
    const waits = wait.checked !== "was" in wait.dataset || (wait.checked && hours.value !== hours.dataset.was);
    const total = changed + Number(waits);
    count.textContent = `${count.dataset.text} ${total}`;
    bar.hidden = total === 0;
    heard.textContent = total === 0 ? "" : `${count.textContent} ${note.textContent}`;
    hours.disabled = !wait.checked;
    hours.required = wait.checked;
  };
  form.addEventListener("input", ({ target }) => {
    if (boxes.includes(target)) follow(target);
    else note.textContent = "";
    refresh();
  });
  // Retour du navigateur : il remet les cases de la saisie après le chargement.
  addEventListener("pageshow", refresh);
  refresh();
}
