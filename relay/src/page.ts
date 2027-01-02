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
    where: "In Slicenv open Settings (Ctrl+,) → Claude and MCP → Claude 3D Builds, and click “Get a code”.",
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
    phishing: "Close this page if another person sent you the link or is asking for the code.",
    waiting: "Allow access in Slicenv",
    number: "Slicenv shows a request with this number:",
    same: "Click “Allow” there only if the number is the same. This page continues by itself.",
    wrong: "This code is wrong or has expired. Check it or get a new one in Slicenv.",
    attempt: "Too many wrong codes. Go back to Claude and connect again.",
    limited: "Too many wrong codes from your network or from everyone. Try again in 10 minutes.",
    closed: "The Slicenv server is temporarily not accepting new connections, so Slicenv does not issue a code.",
    offline: "Slicenv with this code is not connected. Check the connection in its settings and get a new code.",
    gone: "This sign-in is finished or has expired",
    goneText: "Go back to Claude. If it is not connected, connect again.",
    paused: "The Slicenv server is temporarily not accepting connections",
    pausedText: "Its operator has turned it off for now. Try again later or use your own server.",
    busy: "The Slicenv server has reached its daily limit",
    busyText: "It works again after 00:00 UTC.",
    broken: "This sign-in link does not work",
    brokenText: "Go back to Claude and connect again.",
    signin: "This Google sign-in is finished or has expired",
    signinText: "Go back to Slicenv and start signing in again. The sign-in works only in a browser on the same computer.",
    crowded: "Too many sign-in attempts",
    crowdedText: "Try again in 10 minutes.",
    unavailable: "Claude’s site does not answer",
    unavailableText: "Slicenv could not check who asks for access. Try again in a minute.",
  },
  uk: {
    title: "Підключити Claude до Slicenv",
    asks: (app: string) => `${app} просить доступ до Slicenv на вашому комп’ютері.`,
    label: "Код зі Slicenv",
    where: "У Slicenv відкрийте Налаштування (Ctrl+,) → «Claude і MCP» → «Claude 3D Builds» й натисніть «Отримати код».",
    connect: "Підключити",
    cancel: "Скасувати",
    can: "Claude зможе",
    canList: [
      "переглядати відкритий у Slicenv проєкт: назви й розміри об’єктів, зображення, параметри друку",
      "запускати нарізку й переглядати її результати",
      "додавати моделі та змінювати проєкт, якщо ви дозволите редагування у Slicenv",
    ],
    cannot: "Claude не матиме доступу до принтера й файлів на комп’ютері та не зможе розпочати друк.",
    passes: "Моделі та відповіді передаються через цей сервер і не зберігаються на ньому.",
    returns: (host: string) => `Після надання доступу ви повернетеся на ${host}.`,
    local: "Доступ отримає програма на цьому комп’ютері. Продовжуйте, лише якщо ви щойно розпочали підключення в цій програмі.",
    phishing: "Закрийте цю сторінку, якщо посилання на неї вам надіслала інша людина або якщо у вас просять код.",
    waiting: "Дозвольте доступ у Slicenv",
    number: "Slicenv показує запит із таким числом:",
    same: "Натисніть у Slicenv «Дозволити», якщо числа збігаються. Після цього сторінка оновиться автоматично.",
    wrong: "Код неправильний або термін його дії минув. Перевірте код або отримайте новий у Slicenv.",
    attempt: "Перевищено кількість спроб введення коду. Поверніться до Claude й почніть підключення знову.",
    limited: "Перевищено кількість спроб введення коду. Повторіть спробу через 10 хвилин.",
    closed: "Сервер Slicenv тимчасово не приймає нових підключень, тому програма не видає коду.",
    offline: "Slicenv, який видав цей код, не підключено до сервера. Перевірте зв’язок у налаштуваннях Slicenv і отримайте новий код.",
    gone: "Сеанс входу завершено або термін його дії минув",
    goneText: "Поверніться до Claude. Якщо підключення не встановлено, почніть його знову.",
    paused: "Сервер Slicenv тимчасово не приймає підключень",
    pausedText: "Адміністратор тимчасово вимкнув сервер. Повторіть спробу пізніше або скористайтеся власним сервером.",
    busy: "Сервер Slicenv вичерпав денний ліміт",
    busyText: "Робота відновиться після 00:00 UTC.",
    broken: "Це посилання для входу не працює",
    brokenText: "Поверніться до Claude й почніть підключення знову.",
    signin: "Вхід через Google завершено або термін його дії минув",
    signinText: "Поверніться до Slicenv і почніть вхід знову. Вхід працює лише в браузері на тому самому комп’ютері.",
    crowded: "Перевищено кількість спроб входу",
    crowdedText: "Повторіть спробу через 10 хвилин.",
    unavailable: "Сайт Claude не відповідає",
    unavailableText: "Slicenv не вдалося перевірити програму, яка запитує доступ. Повторіть спробу через хвилину.",
  },
} as const;

export type FormError = "wrong" | "attempt" | "limited" | "offline";
export type Notice = "gone" | "paused" | "busy" | "broken" | "unavailable" | "signin" | "crowded";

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
  given: { client: Client; redirect: URL; loopback: boolean; cancel: string; hidden: Record<string, string>; error?: FormError; closed?: boolean; headers?: Record<string, string> },
): Response {
  const t = TEXT[lang];
  const { error } = given;
  const hidden = Object.entries(given.hidden)
    .map(([name, value]) => `<input type="hidden" name="${name}" value="${escape(value)}">`)
    .join("\n");
  const body = `<p class="lead">${escape(t.asks(appName(given.client)))}</p>
${given.closed ? `<p class="error" role="status">${escape(t.closed)}</p>\n` : ""}<form method="post" action="/authorize">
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
