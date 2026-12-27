# Позиціонування релізу Slicenv 0.2.0

> Статус: **чернетка до релізу 0.2.0**. Перед публікацією обов’язково запишіть живий прохід `3D Builds → Slicenv → правка → заміна деталі` (див. [checklist.md](checklist.md)).

## Одна головна думка

- **UK:** «Claude 3D Builds проєктує. Slicenv готує до друку.»
- **EN:** "From Claude 3D Builds straight to your print plate."

3D Builds — це бета-інструмент Anthropic у claude.ai для платних планів (Pro, Max, Ultra), який створює 3D-модель із розмови. Без Slicenv ви завантажуєте 3MF і самі відкриваєте його в слайсері. Зі Slicenv чат сам кладе деталі на пластини, виставляє потрібні числові параметри, нарізає через ваш OrcaSlicer або Bambu Studio і дивиться на рендер та окремі шари. Коли ви просите підправити деталь, оновлюється лише вона — решта розкладки й налаштування лишаються. Друкує завжди людина.

## Три докази

1. **Правка однієї деталі не ламає пластину.** Коли ви змінюєте деталь у розмові, нова версія замінює лише її (`replace_model`): місце деталі, решта розкладки й ваші налаштування лишаються на місці.
2. **Чат бачить нарізку, але не торкається принтера.** Нарізає встановлений у вас OrcaSlicer або Bambu Studio. Claude отримує час друку, витрату пластику, попередження, дивиться на рендер пластини й окремі шари, а зроблена ним нарізка одразу стає нарізкою вашого вікна. Водночас у чату немає команд принтера, він не бачить шляхів файлів і не може читати чи змінювати власний G-code. Правки з чату вимкнені, доки ви самі їх не дозволите.
3. **Підключення за кодом і робота у фоні.** Вмикаєте зв’язок у Slicenv, додаєте конектор `https://mcp.slicenv.borys.app/mcp` у Claude, вводите одноразовий код і підтверджуєте запит у Slicenv. На Linux і Windows Slicenv може лишатися в системному треї із закритим вікном, щоб чат продовжував працювати (на macOS фоновий режим недоступний).

## Для кого

- **Користувачі Claude 3D Builds (плани Pro, Max, Ultra)**, які хочуть переходити від правки в чаті одразу до підготовленої пластини замість щоразу завантажувати 3MF і відкривати його вручну.
- **Користувачі OrcaSlicer і Bambu Studio**, яким потрібен безплатний відкритий застосунок для розкладки, перегляду шарів і друку (локальна мережа або Bambu Connect на Windows і macOS) поверх уже знайомих рушіїв нарізки.
- **Користувачі claude.ai та Claude Code**, які підключають локальні інструменти через MCP-конектори й цінують чіткі межі прав доступу.

## Чого не обіцяти й про що попереджати чесно

- **Завжди позначати як Experimental.** Зв’язок із Claude у браузері — експериментальна функція. Потрібні запущений Slicenv і доступ до інтернету; спільний сервер має денні ліміти й може бути поставлений на паузу.
- **Чесно пояснювати приватність і межу 30 МБ.** Модель і відповіді проходять через сервер Slicenv: він їх не зберігає, проте адміністратор сервера має технічну можливість їх переглянути. Обмеження на розмір моделі — **30 МБ**. Кому це не підходить, може запустити власний воркер Cloudflare із теки `relay/`.
- **Незалежний проєкт.** Писати *works with* («працює з»), а не *official*, *partner* чи *integration by Anthropic*. Не представляти Bambu Lab або OrcaSlicer як партнерів. Де дозволяє обсяг, прямо вказувати, що Slicenv не пов’язаний з Anthropic.
- **Не обіцяти 3D Builds на безплатному плані.** Це бета Anthropic для платних планів Pro, Max і Ultra, яка може змінитися або бути недоступною.
- **Не обіцяти автономний друк і друк через Bambu Cloud.** Друкує лише людина. Друк через Bambu Cloud зі Slicenv неможливий (Bambu Lab приймає хмарні завдання лише від власного підписаного ПЗ).
- **Не обіцяти повної підтримки macOS.** Збірка macOS експериментальна, не підписана й не перевірялася на реальному Mac; фоновий режим на macOS недоступний.
- **Жодних вигаданих цифр, відгуків і гучних порівнянь.** Без слів «революційний», «seamless», «game-changer», без нагромадження емодзі.

## П’ять варіантів заголовка

1. **Claude 3D Builds проєктує. Slicenv готує до друку.**
   *(EN: From Claude 3D Builds straight to your print plate.)*
2. **Від розмови в Claude 3D Builds одразу на пластину в Slicenv — без завантаження 3MF після кожної правки**
   *(EN: From Claude 3D Builds straight to your print plate — no re-downloading 3MF after every tweak)*
3. **Slicenv 0.2.0: чат у claude.ai розкладає й нарізає деталі з 3D Builds, а друк запускаєте ви**
   *(EN: Slicenv 0.2.0: Claude 3D Builds lays out and slices your parts, you press Print)*
4. **Змінили деталь у Claude 3D Builds — у Slicenv оновилася лише вона, решта пластини лишилася**
   *(EN: Tweak a part in Claude 3D Builds, replace only that part on your plate in Slicenv)*
5. **Show HN: Slicenv 0.2.0 — від Claude 3D Builds просто на вашу пластину для друку**
   *(EN: Show HN: Slicenv 0.2.0 – From Claude 3D Builds straight to your print plate)*

## Ключовий абзац про підключення

**UK:**
> Увімкніть зв’язок у налаштуваннях Slicenv (**Claude й інші AI** → **Claude 3D Builds**), додайте в Claude власний конектор `https://mcp.slicenv.borys.app/mcp` (або встановіть плагін), введіть одноразовий код зі Slicenv і підтвердіть доступ у застосунку. Акаунт не потрібен. Функція експериментальна: модель до 30 МБ проходить через сервер Slicenv — модель на ньому не зберігається, проте адміністратор сервера має технічну можливість її переглянути. Якщо не хочете користуватися спільним сервером, можна розгорнути власний воркер Cloudflare із теки `relay/`.

**EN:**
> Turn on the connection in Slicenv (**Claude and other AI** → **Claude 3D Builds**), add `https://mcp.slicenv.borys.app/mcp` as a custom connector in Claude (or install the plugin), enter the one-time code from Slicenv, and confirm access in the app. No account is needed. This is an Experimental feature: models (up to 30 MB) pass through the Slicenv server — it does not store them, though the operator could technically see them. If you prefer not to use the shared server, you can run your own Cloudflare Worker from the `relay/` folder.

## Таблиця опори тверджень

Усі твердження в матеріалах релізу спираються лише на `docs/releases/v0.2.0.md` та `integrations/claude-plugin/README.md`:

| Твердження | Джерело |
|---|---|
| Slicenv — безплатний відкритий настільний застосунок для 3D-друку; нарізає OrcaSlicer або Bambu Studio; сайт `slicenv.borys.app` | [v0.2.0.md:3](../../releases/v0.2.0.md#L3) |
| Claude 3D Builds (Experimental): чат передає модель, розкладає по пластинах, виставляє числові параметри, нарізає, дивиться на рендер і окремі шари | [v0.2.0.md:17-20](../../releases/v0.2.0.md#L17-L20), [README.md:3](../../../integrations/claude-plugin/README.md#L3) |
| Нова версія деталі замінює лише її (`replace_model`); місце, решта розкладки й налаштування лишаються | [v0.2.0.md:20](../../releases/v0.2.0.md#L20), [v0.2.0.md:62](../../releases/v0.2.0.md#L62), [README.md:3](../../../integrations/claude-plugin/README.md#L3) |
| Нарізка, зроблена агентом, одразу стає нарізкою вікна: можна переглядати й друкувати | [v0.2.0.md:65](../../releases/v0.2.0.md#L65) |
| Правки з чату вимкнені, доки людина їх не дозволить; вибір між «Перегляд і нарізка» та «Перегляд, нарізка й редагування»; перемикач і кнопка «Відключити» | [v0.2.0.md:21](../../releases/v0.2.0.md#L21), [README.md:17-19](../../../integrations/claude-plugin/README.md#L17-L19) |
| У чату немає команд принтера; шляхи файлів, дані принтера й власний G-code не передаються; друкує лише людина | [v0.2.0.md:21](../../releases/v0.2.0.md#L21), [README.md:3](../../../integrations/claude-plugin/README.md#L3), [README.md:36](../../../integrations/claude-plugin/README.md#L36) |
| Підключення без акаунта: увімкнути в Slicenv (**Claude and other AI** → **Claude 3D Builds**), додати `https://mcp.slicenv.borys.app/mcp` (або плагін), ввести одноразовий код на 5 хв, підтвердити двозначне число | [v0.2.0.md:22](../../releases/v0.2.0.md#L22), [README.md:7-19](../../../integrations/claude-plugin/README.md#L7-L19) |
| Спільний сервер Slicenv не зберігає моделі й відповіді, проте адміністратор сервера має технічну можливість їх переглянути; альтернатива — власний воркер Cloudflare із `relay/` (потрібен термінал) | [v0.2.0.md:23](../../releases/v0.2.0.md#L23), [README.md:31-36](../../../integrations/claude-plugin/README.md#L31-L36) |
| Обмеження: модель до 30 МБ; потрібні запущений Slicenv та інтернет; спільний сервер має денні ліміти й може бути поставлений на паузу; 3D Builds — бета Anthropic для платних планів | [v0.2.0.md:94](../../releases/v0.2.0.md#L94) |
| Фоновий режим у треї без вікна на Linux і Windows (вимкнений типово); на macOS недоступний; у GNOME потрібне розширення AppIndicator | [v0.2.0.md:24](../../releases/v0.2.0.md#L24), [v0.2.0.md:95](../../releases/v0.2.0.md#L95), [README.md:21](../../../integrations/claude-plugin/README.md#L21) |
| Платформи: Linux x86_64, Windows 10/11 x64 (не підписана), macOS (експериментальна, не підписана, не перевірена на реальному Mac) | [v0.2.0.md:80-89](../../releases/v0.2.0.md#L80-L89), [v0.2.0.md:109](../../releases/v0.2.0.md#L109) |
| Друк: локальна мережа або Bambu Connect (Windows, macOS); друк через Bambu Cloud неможливий; Klipper перевірено лише на емуляторі Moonraker | [v0.2.0.md:96](../../releases/v0.2.0.md#L96), [v0.2.0.md:102](../../releases/v0.2.0.md#L102) |
| Політика конфіденційності: `https://slicenv.borys.app/privacy` | [README.md:38](../../../integrations/claude-plugin/README.md#L38) |
