"use strict";
/* Arabic (Egyptian) for the main surfaces, right to left.
   The choice lives in localStorage ("swooplet-lang": auto|en|ar) so every
   window shares it; auto follows the system language. Static words are
   swapped by exact English text; dynamic words go through I18N.t(en, ar).
   Typed Arabic already reaches the router as text, unchanged. */
window.I18N = (() => {
  const store = {
    get() { try { return localStorage.getItem("swooplet-lang") || "auto"; } catch { return "auto"; } },
    set(v) { try { localStorage.setItem("swooplet-lang", v); } catch {} },
  };
  const arabic = () => store.get() === "ar" || (store.get() === "auto" && (navigator.language || "").startsWith("ar"));
  const AR = {
    // pill
    "Type or say what to do": "اكتب أو قول عايز إيه",
    "Listening. Say or type what to do": "بسمعك. قول أو اكتب عايز إيه",
    "Ask a follow-up": "اسأل سؤال تاني",
    "Tell Swooplet what to do": "قول لسبوبلت يعمل إيه",
    "Talk": "اتكلم", "Send": "ابعت", "Stop": "وقف", "Stop listening": "وقف السمع",
    "No": "لا", "Yes": "أيوه", "Settings": "الإعدادات",
    // settings
    "Swooplet settings": "إعدادات سبوبلت", "Close settings": "اقفل الإعدادات",
    "Permissions": "الأذونات", "Accessibility": "إمكانية الوصول",
    "To press buttons and type for you": "عشان يدوس على الزراير ويكتب بدالك",
    "Screen Recording": "تسجيل الشاشة",
    "To find things by looking. Pictures stay on this computer unless you choose a provider": "عشان يلاقي الحاجات بالنظر. الصور بتفضل على الكمبيوتر ده إلا لو اخترت مزود تاني",
    "Allow": "اسمح", "Allowed": "مسموح",
    "Model": "النموذج", "Which model": "أنهي نموذج",
    "Swooplet on this computer": "سبوبلت على الكمبيوتر ده", "Another provider": "مزود تاني",
    "Model file": "ملف النموذج", "Eyes and ears": "العين والودن", "Engine": "المحرك",
    "Choose": "اختار", "Provider": "المزود", "Address": "العنوان", "Key": "المفتاح",
    "Paste your key": "الصق المفتاح بتاعك", "Save": "احفظ",
    "Test the model": "جرب النموذج",
    "iPhone": "الآيفون", "Use from your iPhone": "الاستخدام من الآيفون",
    "The Swooplet app on your phone can give commands and see this screen. Everything is encrypted and goes straight from one to the other": "تطبيق سبوبلت على موبايلك يقدر يدي أوامر ويشوف الشاشة دي. كل حاجة مشفرة وبتروح من واحد للتاني على طول",
    "Screen to show": "الشاشة اللي تتعرض",
    "Only this display is streamed to the phone": "الشاشة دي بس اللي بتتبعت للموبايل",
    "Connect a phone": "وصّل موبايل",
    "Whoever scans the code can control this computer": "اللي يمسح الكود يقدر يتحكم في الكمبيوتر ده", "Show code": "اعرض الكود", "Hide code": "اخفي الكود", "New code": "كود جديد",
    "Behaviour": "السلوك",
    "Ask before risky things": "اسأل قبل الحاجات الخطرة",
    "Deleting, sending, buying, publishing. Answer by voice or with the buttons": "الحذف والإرسال والشراء والنشر. رد بصوتك أو بالزراير",
    "Work in the background": "اشتغل في الخلفية",
    "You keep your mouse, keyboard and window. Swooplet works beside you": "الماوس والكيبورد والنافذة يفضلوا بتوعك. سبوبلت بيشتغل جنبك",
    "Web search": "بحث الويب",
    "Answers questions from the web. Only the words of your question are sent": "بيجاوب على الأسئلة من الويب. كلمات سؤالك بس اللي بتتبعت",
    "Brave Search key": "مفتاح بحث Brave", "Optional": "اختياري",
    "Practice": "تدريب",
    "Only shows what it would do and presses nothing": "بيوريك بس هيعمل إيه وميدوسش على حاجة",
    "Listen as soon as it opens": "اسمع أول ما يفتح",
    "Sounds": "الأصوات", "Shortcut": "الاختصار",
    "Tap to open, hold to talk": "دوس للفتح، ودوس مطول للكلام",
    "Language": "اللغة",
    "The words on screen, right to left in Arabic. Arabic commands work typed or from the iPhone": "الكلام على الشاشة، من اليمين لليسار بالعربي. الأوامر بالعربي بتشتغل مكتوبة أو من الآيفون",
    "Auto": "تلقائي",
    // card
    "Swooplet answer": "رد سبوبلت",
    "Your screen when you asked": "شاشتك لما سألت",
    "Where this comes from": "المصدر",
  };
  function apply() {
    const ar = arabic();
    document.documentElement.lang = ar ? "ar-EG" : "en";
    document.documentElement.dir = ar ? "rtl" : "ltr";
    if (!ar) return;
    const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const nodes = [];
    while (walk.nextNode()) nodes.push(walk.currentNode);
    for (const n of nodes) {
      const hit = AR[n.textContent.trim()];
      if (hit) n.textContent = n.textContent.replace(n.textContent.trim(), hit);
    }
    for (const el of document.querySelectorAll("[placeholder],[aria-label],[title]")) {
      for (const a of ["placeholder", "aria-label", "title"]) {
        if (el.getAttribute(a) && AR[el.getAttribute(a)]) el.setAttribute(a, AR[el.getAttribute(a)]);
      }
    }
    if (AR[document.title]) document.title = AR[document.title];
  }
  return {
    arabic,
    t: (en, ar) => (arabic() ? ar : en),
    get choice() { return store.get(); },
    set choice(v) { store.set(v); location.reload(); },
    apply,
  };
})();
addEventListener("DOMContentLoaded", () => window.I18N.apply());
addEventListener("storage", (e) => { if (e.key === "swooplet-lang") location.reload(); });
