# Каталог Claude: чернетка подання

Нічого з цього ще не подано. Подає людина через [claude.ai/directory/manage](https://claude.ai/directory/manage). Вимоги звірено
2026-12-24 з [поданням конектора](https://claude.com/docs/connectors/building/submission.md) і
[критеріями перевірки](https://claude.com/docs/connectors/building/review-criteria.md).

## Звірка з правилами 02.01.2027

- **Хто подає:** будь-який платний план Claude зі свого акаунта. Форма просить «Company name and website»; чи годиться приватна
  особа, сторінки не кажуть — запитати.
- **Перевірка:** автоматична, типово — у розділ Community; його [сторінка про тестування](https://claude.com/docs/connectors/building/testing.md)
  тестового акаунта не вимагає. Статус Verified перевіряє людина, довше. [Політика](https://support.claude.com/en/articles/13145358-anthropic-software-directory-policy)
  (3.D) просить тестовий доступ без винятків, тож кроки для перевіряльника лишаються в заявці.
- **Опис має точно відповідати дії**, помилка — пояснювати, що сталося. Описи аргументів, підказки,
  попередження й помилки — англійською з 02.01.2027; як це влаштовано — [MCP.md](MCP.md#мова-відповідей).
- **Файли.** Є новий спосіб передавати файли ([files](https://claude.com/docs/connectors/building/files.md)): експериментальний, лише для
  конекторів із каталогу, зі схваленням адреси. Наш `create_upload` з `curl` іде іншим шляхом; чи прийнятний він, сторінки не
  кажуть — питання 3 нижче. Перейти на новий спосіб можна після публікації.
- **Зміна інструментів** після публікації подання не потребує, але про суттєві зміни (дані, адреси, можливості) треба повідомляти.
  Тому вхід через Google і кілька комп’ютерів мають бути готові й описані в політиці приватності **до** подання.
- Ретранслятор до програми на комп’ютері людини правилами не згаданий — питання 1 нижче.

## Перед поданням

| Що | Стан |
|---|---|
| Спільний сервер викладено й увімкнено | викладено: `POST /mcp` без токена дає 401 (30.12.2026). Чи ввімкнено його для всіх (`SHARED:on`), перевірити входом із нового Slicenv: [порядок](RELAY.md#спільний-сервер-викладання) |
| Випуск Slicenv із входом за кодом | так, 0.2.0 (29.12.2026) |
| Політика приватності за адресою `https://slicenv.borys.app/privacy` | сторінка відкривається (30.12.2026); перед поданням звірити її текст із [чернеткою](#privacy-policy-draft) |
| Контактна адреса | **[вписати]** у політику й форму |
| Публічна документація англійською | [README плагіна](../integrations/claude-plugin/README.md); RELAY.md — українською |
| Кожен інструмент перевірено в Claude | ні: форма просить це підтвердити |
| `title` і підказки `readOnlyHint` / `destructiveHint` | так, перевіряє тест у `crates/mcp/tests/relay.rs` |
| `claude plugin validate integrations/claude-plugin --profile directory --strict` | проходить |
| Іконка | `integrations/claude-plugin/.claude-plugin/icon.png`, 1024 × 1024. Каталог бере її один раз, при першому збереженні |

Мова: усе, що читає модель, — англійською. Тест `replies_are_in_english` (`crates/mcp/tests/relay.rs`) викликає кожен віддалений
інструмент з помилкою й шукає кирилицю у відповіді; переліки інструментів, віддалений і локальний, перевіряються разом зі схемами.
Українськими лишаються поля `label_uk` / `description_uk` з `explain_setting` і дані людини: назви моделей, файлів і профілів.

## Listing (English draft)

**Name:** Slicenv

**One-liner** (up to 200 characters):
> From Claude 3D Builds straight to your print plate: send models to the Slicenv slicer, arrange, slice and check the layers.

**Description** (up to 2,000 characters):
> Slicenv is a free, open-source 3D-printing slicer for Linux, Windows and macOS. This connector lets Claude work with the project that is open in Slicenv on your computer.
>
> Claude 3D Builds designs the model, and Slicenv gets it ready to print. Claude can send a model it has made, lay parts out on plates, change numeric print settings, look at renders of the plate, slice it with the Bambu Studio or OrcaSlicer engine and look at the sliced layers. It then tells you the print time, the filament and every warning. When you change one part, Claude replaces only that part, and the rest of the layout stays.
>
> You stay in control. The connection is off until you turn it on. You approve each new connection in Slicenv, and editing needs a separate permission. Claude cannot start, stop or watch a print, and it has no access to your printers, files or custom G-code. You review the result and print it yourself.
>
> Slicenv has to be running on your computer while you use the connector.

**Categories:** вибрати у формі; найближчі за змістом — дизайн і продуктивність.

**Documentation:** `https://github.com/arximus88/slicenv/tree/main/integrations/claude-plugin`
· **Privacy policy:** `https://slicenv.borys.app/privacy` · **Support:** `https://github.com/arximus88/slicenv/issues`,
**[contact email]** · **Slug:** `slicenv` (після публікації не змінюється)

## Use cases

1. "Design a box with a hinged lid, send it to Slicenv, put the lid on a second plate and slice both."
2. "Make the lid 2 mm thicker and replace only it in Slicenv."
3. "Look at the first layer in Slicenv. Are the hinge parts separate, and does the brim lock them together?"
4. "Compare 0.12 mm and 0.20 mm layers for this project: time and filament."

**Before connecting users need:** Slicenv 0.2.0 or newer with a slicing engine (Slicenv offers to download one). No account and no printer.
**Reads and writes:** both. Writes need a separate switch in Slicenv.

## Інші кроки форми

| Крок | Відповідь |
|---|---|
| Connection | `https://mcp.slicenv.borys.app/mcp`, одна адреса для всіх |
| Authentication | Required; OAuth 2.0, CIMD (`oauth_cimd`), публічний клієнт, PKCE S256 |
| Data handling | API власний: Slicenv і його сервер. Медичних даних і реклами немає |
| Compliance | грошей не переказує, зображень через AI не створює: рендери — звичайна растеризація моделі людини |

## Test access for a reviewer (English draft)

> No test account is needed, and no printer. Every installation of Slicenv is its own account.
>
> 1. Install Slicenv from https://slicenv.borys.app and start it. The setup wizard offers to download a slicing engine; pick any printer model, for example Bambu Lab A1, and skip connecting a printer.
> 2. Open Settings (Ctrl+,) → "Claude and MCP" → "Claude 3D Builds". Turn on the connection.
> 3. In Claude add the connector and click Connect. In Slicenv click "Get a code", type the code on the sign-in page, check that both show the same number, choose "View, slice and edit", and click "Allow".
> 4. Ask: "Create a 20 mm cube as an STL, send it to Slicenv, show me the plate and slice it."
> 5. Tools that need an object work after step 4. `redo` needs a previous `undo`, and `delete_plate` needs a second plate (`move_to_plate` with `create_plates: true` makes one).
> 6. To check revocation, click "Disconnect" in Slicenv: the next call gets 401.
>
> With Slicenv closed, tools return an error that asks the user to start it. This is expected.

Перевіряльник може не захотіти ставити програму. Запасний варіант — віртуальна машина з готовим Slicenv, доступ до
якої людина дає листом. У форму каталогу облікових даних не вписувати.

## Privacy policy (draft)

> **Slicenv for Claude: privacy policy**
>
> *Effective date: [date]*
>
> This policy covers the connection between Claude and the Slicenv app through the shared server `mcp.slicenv.borys.app`. The connection is off until you turn it on.
>
> **What passes through the server.** When you ask Claude to work with Slicenv, the server forwards Claude's requests to the app on your computer and the answers back. These contain model files that Claude sends, names and sizes of objects, pictures of the plate and of the sliced layers, profile names, numeric print settings and slicing results. Slicenv removes file paths, printer details and custom G-code before it answers. The server does not store or log this content. The server does not receive your name, your email address or your Claude account. The traffic is encrypted on its way to and from the server, but not end to end: the operator of the server is technically able to view it in transit. The server's source code is public.
>
> **What the server stores.**
> - A random identifier of your Slicenv installation and SHA-256 hashes of its secrets and of access tokens. The secrets themselves are not stored.
> - For each connection you approved: the name and domain of the client (for example, Claude), and when it was approved and last used.
> - The list of tools of your Slicenv version, so that Claude can show them while Slicenv is closed.
> - Daily counters: number of requests, files, megabytes and seconds.
> - IP addresses, hashed with a random key that changes every day, to stop code guessing and abuse.
>
> The country the sign-in page was opened from is shown to you in Slicenv and is kept with the record of your last sign-in until the next one. The page uses one cookie, needed to sign in. There is no advertising, analytics or tracking.
>
> **How it is used.** Only to run the connection, protect it from abuse and keep it within its limits. It is not sold and not used to train AI models.
>
> **Who else receives data.** Cloudflare, Inc. hosts the server and processes the traffic on our behalf. Claude is provided by Anthropic: what Claude receives is covered by Anthropic's own privacy policy. We do not share data with anyone else, unless the law requires it.
>
> **How long it is kept.** Hashed IP addresses: up to 24 hours. Sign-in codes: 5 minutes. A connection: until you disconnect it, or 90 days without use. Everything about an installation is deleted after 90 days without connecting to the server. Uploaded models are kept only on your computer, in a temporary folder, for up to one hour.
>
> **Your choices.** "Disconnect" in Slicenv ends Claude's access at once. Turning off "Claude 3D Builds" stops all traffic. To have the server data deleted earlier, or with any question, write to us. You can also run your own server instead of the shared one.
>
> **Children.** The service is not directed at children under 13.
>
> **Changes.** We will post changes on this page and update the date above.
>
> **Contact:** slicenv@borys.app, Borys Kharchenko

Перед публікацією людина має перевірити: хто юридично є оператором, чи потрібні для її країни згадки про права за GDPR (доступ,
видалення, скарга), і чи працює адреса slicenv@borys.app. Це чернетка, а не юридична порада.

## Питання до Anthropic

Поставити до подання: `mcp-review@anthropic.com`.

> Hello,
>
> We are preparing a connector for Slicenv, an open-source 3D-printing slicer. Before we submit it, we would like to check that its design fits the directory.
>
> The MCP server at `mcp.slicenv.borys.app` is a relay. The tools run in the Slicenv app on the user's own computer, which keeps an outgoing WebSocket to the relay. The relay signs users in with OAuth 2.1 (CIMD, PKCE) and forwards each request to that user's app only. We develop both the relay and the app.
>
> 1. Is a remote server that forwards requests to first-party software on the user's computer acceptable, or should this be a local connector (MCPB) instead? We chose a remote server because it has to work in claude.ai on the web.
> 2. When the app is closed, `tools/list` returns the last known list, and tool calls return an error that asks the user to start the app. Does this meet the functional quality criteria?
> 3. Claude uploads a model with `curl` to a one-time address returned by the `create_upload` tool. Is this pattern acceptable, and does our domain need to be allowed for the code execution environment?
> 4. How would a reviewer like to test it: by installing the app, or on a virtual machine that we provide?
> 5. The connector is made by an individual developer, not a company. What should go into the company fields?
> 6. The plugin contains the connector and a skill. Should we submit the connector and the plugin separately?
>
> Thank you.
