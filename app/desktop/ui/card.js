"use strict";
// The card grows with its text; Rust places it above the pill.
(() => {
  const T = window.__TAURI__, $ = (id) => document.getElementById(id);
  function show(text) {
    $("answer").textContent = text; const h = $("card").querySelector("h1").offsetHeight + $("answer").offsetHeight + 36;
    if (T) T.core.invoke("card_size", { height: Math.min(380, h) }); $("card").scrollTop = $("card").scrollHeight;
  }
  if (T) {
    T.event.listen("answer", (e) => show(e.payload)); T.core.invoke("ready").then((own) => own && Glass.use({ radius: 26, margin: 18 }));
    T.event.listen("behind", (e) => { const i = new Image(); i.onload = () => Glass.behind(i); i.src = e.payload; });
    addEventListener("keydown", (e) => { if (e.key === "Escape") T.core.invoke("hide"); });
  } else {
    if (parent !== window && parent.behind && Glass.use({ radius: 26, margin: 18 })) parent.behind(frameElement, Glass.behind);
    show("This is the music app. An album by Miles Davis is playing, and the green button at the top pauses it.");
  }
})();
