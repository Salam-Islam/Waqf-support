"use strict";
// « Parler » dans « Demander » (P1-T25d, ADR 0021) : un appui commence, un appui termine, 15 secondes au plus. Jamais d'écoute sans appui,
// jamais la dictée du navigateur. Le son part à notre serveur en WAV, et le texte revient dans le champ comme un ordre tapé.
(() => {
  const RATE = 16_000;
  const MAX_MS = 15_000;
  const start = () => {
    const bar = document.getElementById("parole");
    const talk = document.getElementById("parole-parler");
    if (!bar || !talk || !navigator.mediaDevices?.getUserMedia || !window.MediaRecorder) return;
    talk.hidden = false;
    const label = talk.getAttribute("aria-label") ?? "";
    // La prise de son en cours ; une autre, ou un abandon, la remplace : ce qui revient pour elle ne fait plus rien.
    let turn = null;
    const tell = (detail) => bar.dispatchEvent(new CustomEvent("voix", { detail }));
    const say = (key) => tell({ state: talk.dataset[key] ?? "" });
    const name = (text) => {
      talk.setAttribute("aria-label", text);
      talk.title = text;
    };
    // Rend le micro : le témoin du navigateur s'éteint.
    const release = (mine) => {
      clearTimeout(mine.timer);
      for (const track of mine.stream?.getTracks() ?? []) track.stop();
      if (turn === mine) {
        talk.classList.remove("ecoute");
        name(label);
      }
    };
    const abandon = () => {
      const mine = turn;
      if (!mine) return;
      release(mine);
      turn = null;
      mine.stop.abort();
      if (mine.recorder?.state === "recording") mine.recorder.stop();
    };

    // 16 bits, un canal, 16 kHz, en-tête de 44 octets : la seule forme que le serveur accepte.
    const wav = async (blob) => {
      const heard = await new OfflineAudioContext(1, 1, RATE).decodeAudioData(await blob.arrayBuffer());
      const sound = heard.getChannelData(0).subarray(0, (RATE * MAX_MS) / 1000);
      const view = new DataView(new ArrayBuffer(44 + sound.length * 2));
      const text = (at, letters) => Array.from(letters).forEach((c, i) => view.setUint8(at + i, c.charCodeAt(0)));
      text(0, "RIFF");
      view.setUint32(4, 36 + sound.length * 2, true);
      text(8, "WAVEfmt ");
      view.setUint32(16, 16, true);
      view.setUint16(20, 1, true);
      view.setUint16(22, 1, true);
      view.setUint32(24, RATE, true);
      view.setUint32(28, RATE * 2, true);
      view.setUint16(32, 2, true);
      view.setUint16(34, 16, true);
      text(36, "data");
      view.setUint32(40, sound.length * 2, true);
      sound.forEach((level, i) => view.setInt16(44 + i * 2, Math.max(-1, Math.min(1, level)) * 32_767, true));
      return view.buffer;
    };

    const send = async (mine, blob) => {
      say("hearing");
      try {
        const res = await fetch(talk.dataset.url, {
          method: "POST",
          headers: {
            "HX-CSRF": document.querySelector('meta[name="csrf-token"]')?.content ?? "",
            Accept: "application/json",
            "Content-Type": "audio/wav",
          },
          body: await wav(blob),
          credentials: "same-origin",
          redirect: "error",
          signal: AbortSignal.any([mine.stop.signal, AbortSignal.timeout(40_000)]),
        });
        const data = res.ok ? await res.json() : null;
        if (turn !== mine) return;
        turn = null;
        if (data?.kind === "heard") tell({ said: String(data.text) });
        else say(["silent", "long", "busy", "off"].includes(data?.why) ? data.why : "failed");
      } catch {
        if (turn !== mine) return;
        turn = null;
        say("failed");
      }
    };

    const listen = async () => {
      const mine = { stop: new AbortController() };
      turn = mine;
      tell({ state: "" }); // ce qui attendait « Valider », ou une phrase en lecture, ne vaut plus
      try {
        mine.stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1 } });
        if (turn !== mine) return release(mine); // abandonné pendant la question du navigateur
        const parts = [];
        mine.recorder = new MediaRecorder(mine.stream);
        mine.recorder.addEventListener("dataavailable", (event) => parts.push(event.data));
        mine.recorder.addEventListener("stop", () => {
          release(mine);
          if (turn === mine) send(mine, new Blob(parts, { type: mine.recorder.mimeType }));
        });
        mine.recorder.start();
      } catch (error) {
        release(mine);
        if (turn !== mine) return;
        turn = null;
        return say(error?.name === "NotAllowedError" ? "denied" : "none");
      }
      mine.timer = setTimeout(() => mine.recorder.stop(), MAX_MS);
      talk.classList.add("ecoute");
      name(talk.dataset.stop ?? label);
      tell({ state: talk.dataset.listening ?? "", begins: true });
    };

    talk.addEventListener("click", () => {
      if (!turn) listen();
      else if (turn.recorder?.state === "recording") turn.recorder.stop();
    });
    // Échap pendant l'écoute ou la lecture : rien n'est fait, le panneau reste ouvert.
    bar.addEventListener(
      "keydown",
      (event) => {
        if (event.key !== "Escape" || !turn) return;
        event.preventDefault();
        event.stopImmediatePropagation();
        abandon();
        tell({ state: "" });
      },
      true,
    );
    bar.addEventListener("voix-abandon", abandon);
    // Taper reprend la main.
    document.getElementById("parole-texte")?.addEventListener("input", () => {
      if (!turn) return;
      abandon();
      tell({ state: "" });
    });
    window.addEventListener("pagehide", abandon);
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
