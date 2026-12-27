//! Сторінка входу. Без скриптів: чекання — `<meta refresh>`, стилі — окремий файл.
import type { Client } from "./grants";

export type Lang = "en" | "uk";

/** Перша з мов людини, яку ми знаємо. */
export function language(request: Request): Lang {
  const wanted = (request.headers.get("accept-language") ?? "")
    .split(",")
    .map((part) => {
      const [tag = "", q] = part.trim().split(";q=");
      return { tag: tag.toLowerCase().split("-")[0], q: q === undefined ? 1 : Number(q) || 0 };
    })
    .sort((a, b) => b.q - a.q);
  return wanted.find((l) => l.tag === "uk" || l.tag === "en")?.tag === "uk" ? "uk" : "en";
}

const TEXT = {
  en: {
    title: "Connect Claude to Slicenv",
    asks: (app: string) => `${app} asks for access to Slicenv on your computer.`,
    label: "Code from Slicenv",
    where: "In Slicenv open Settings (Ctrl+,) → Claude and other AI → Claude 3D Builds, and click “Get a code”.",
    connect: "Connect",
    cancel: "Cancel",
    can: "Claude will be able to",
    canList: [
      "see the project open in Slicenv: names, sizes, pictures, settings",
      "slice it and read the result",
      "add models and change the project, only if you allow editing in Slicenv",
    ],
    cannot: "It cannot print, control a printer or open your files.",
    passes: "Models and answers pass through this server. It does not store them.",
    returns: (host: string) => `After you allow access, you return to ${host}.`,
    local: "Access goes to a program on this computer. Continue only if you have just started connecting from it.",
    phishing: "Did someone send you this page or ask for your code? Close it.",
    waiting: "Allow access in Slicenv",
    number: "Slicenv shows a request with this number:",
    same: "Click “Allow” there only if the number is the same. This page continues by itself.",
    wrong: "This code is wrong or has expired. Check it or get a new one in Slicenv.",
    attempt: "Too many wrong codes. Go back to Claude and connect again.",
    limited: "Too many wrong codes from your network or from everyone. Try again in 10 minutes.",
    offline: "Slicenv with this code is not connected. Check the connection in its settings and get a new code.",
    gone: "This sign-in is finished or has expired",
    goneText: "Go back to Claude. If it is not connected, connect again.",
    paused: "The shared Slicenv server is paused",
    pausedText: "Its operator has turned it off for now. Try again later or use your own server.",
    busy: "The shared Slicenv server is overloaded",
    busyText: "Its limit for today is used up. It works again after 00:00 UTC.",
    broken: "This sign-in link does not work",
    brokenText: "Go back to Claude and connect again.",
    unavailable: "Claude’s site does not answer",
    unavailableText: "Slicenv could not check who asks for access. Try again in a minute.",
  },
  uk: {
    title: "Підключити Claude до Slicenv",
    asks: (app: string) => `${app} просить доступ до Slicenv на вашому комп’ютері.`,
    label: "Код зі Slicenv",
    where: "У Slicenv відкрийте Налаштування (Ctrl+,) → «Claude й інші AI» → «Claude 3D Builds» й натисніть «Отримати код».",
    connect: "Підключити",
    cancel: "Скасувати",
    can: "Claude зможе",
    canList: [
      "бачити проєкт, відкритий у Slicenv: назви, розміри, зображення, налаштування",
      "нарізати його й читати результат",
      "додавати моделі та змінювати проєкт — лише якщо ви дозволите редагування у Slicenv",
    ],
    cannot: "Друкувати, керувати принтером і відкривати ваші файли він не може.",
    passes: "Моделі й відповіді проходять через цей сервер. Він їх не зберігає.",
    returns: (host: string) => `Коли дозволите доступ, ви повернетеся на ${host}.`,
    local: "Доступ отримає програма на цьому комп’ютері. Продовжуйте, лише якщо щойно самі почали підключення в ній.",
    phishing: "Цю сторінку вам хтось надіслав або просить ваш код? Закрийте її.",
    waiting: "Дозвольте доступ у Slicenv",
    number: "Slicenv показує запит із таким числом:",
    same: "Натисніть там «Дозволити», лише якщо число те саме. Ця сторінка продовжить сама.",
    wrong: "Код хибний або вже не діє. Перевірте його чи отримайте новий у Slicenv.",
    attempt: "Забагато хибних кодів. Поверніться до Claude й підключіть ще раз.",
    limited: "Забагато хибних кодів із вашої мережі або загалом. Спробуйте за 10 хвилин.",
    offline: "Slicenv із цим кодом не на зв’язку. Перевірте зв’язок у його налаштуваннях і отримайте новий код.",
    gone: "Цей вхід завершено або він застарів",
    goneText: "Поверніться до Claude. Якщо він не підключений, підключіть ще раз.",
    paused: "Спільний сервер Slicenv призупинено",
    pausedText: "Той, хто ним керує, тимчасово його вимкнув. Спробуйте пізніше або скористайтеся своїм сервером.",
    busy: "Спільний сервер Slicenv перевантажено",
    busyText: "Його денну межу вичерпано. Він запрацює після 00:00 UTC.",
    broken: "Це посилання для входу не працює",
    brokenText: "Поверніться до Claude й підключіть ще раз.",
    unavailable: "Сайт Claude не відповідає",
    unavailableText: "Slicenv не зміг перевірити, хто просить доступ. Спробуйте за хвилину.",
  },
} as const;

export type FormError = "wrong" | "attempt" | "limited" | "offline";
export type Notice = "gone" | "paused" | "busy" | "broken" | "unavailable";

const escape = (text: string) => text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

function page(lang: Lang, title: string, body: string, init: { status?: number; refresh?: boolean; headers?: Record<string, string> } = {}): Response {
  const html = `<!doctype html>
<html lang="${lang}">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<meta name="robots" content="noindex">
<meta name="color-scheme" content="light dark">
${init.refresh ? '<meta http-equiv="refresh" content="2">\n' : ""}<title>${escape(title)}</title>
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="stylesheet" href="/login.css">
<main>
<img src="/favicon.svg" alt="Slicenv" width="56" height="56">
<h1>${escape(title)}</h1>
${body}
</main>
</html>`;
  return new Response(html, {
    status: init.status ?? 200,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "content-language": lang,
      "cache-control": "no-store",
      "content-security-policy":
        "default-src 'none'; style-src 'self'; img-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
      "x-frame-options": "DENY",
      "x-content-type-options": "nosniff",
      "referrer-policy": "no-referrer",
      "permissions-policy": "camera=(), microphone=(), geolocation=()",
      "strict-transport-security": "max-age=31536000",
      ...init.headers,
    },
  });
}

/** Назва з метаданих — слова самого клієнта, тож поруч завжди домен. */
const appName = (client: Client) => (client.name === client.host ? client.host : `${client.name} (${client.host})`);

export function form(
  lang: Lang,
  given: { client: Client; redirect: URL; loopback: boolean; cancel: string; hidden: Record<string, string>; error?: FormError; headers?: Record<string, string> },
): Response {
  const t = TEXT[lang];
  const { error } = given;
  const hidden = Object.entries(given.hidden)
    .map(([name, value]) => `<input type="hidden" name="${name}" value="${escape(value)}">`)
    .join("\n");
  const body = `<p class="lead">${escape(t.asks(appName(given.client)))}</p>
<form method="post" action="/authorize">
${hidden}
<label for="code">${escape(t.label)}</label>
<input id="code" name="code" required autofocus autocomplete="off" autocapitalize="characters" spellcheck="false" maxlength="20" placeholder="XXXX-XXXX"${
    error ? ' aria-invalid="true" aria-describedby="error where"' : ' aria-describedby="where"'
  }>
${error ? `<p id="error" class="error" role="alert">${escape(t[error])}</p>\n` : ""}<p id="where" class="hint">${escape(t.where)}</p>
<div class="actions"><a href="${escape(given.cancel)}">${escape(t.cancel)}</a><button>${escape(t.connect)}</button></div>
</form>
<h2>${escape(t.can)}</h2>
<ul>${t.canList.map((line) => `<li>${escape(line)}</li>`).join("")}</ul>
<p>${escape(t.cannot)}</p>
<p>${escape(t.passes)}</p>
<p>${escape(t.returns(given.redirect.host))}${given.loopback ? ` <strong>${escape(t.local)}</strong>` : ""}</p>
<p class="warning">${escape(t.phishing)}</p>`;
  return page(lang, t.title, body, { status: error ? 400 : 200, headers: given.headers });
}

export function waiting(lang: Lang, number: number): Response {
  const t = TEXT[lang];
  return page(lang, t.waiting, `<p>${escape(t.number)}</p>\n<p class="number">${number}</p>\n<p>${escape(t.same)}</p>`, { refresh: true });
}

export function notice(lang: Lang, kind: Notice, status: number): Response {
  const t = TEXT[lang];
  return page(lang, t[kind], `<p>${escape(t[`${kind}Text`])}</p>`, { status });
}
