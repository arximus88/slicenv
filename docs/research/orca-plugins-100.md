# Плагіни OrcaSlicer: що варто мати у Slicenv

Знято 29.12.2026 близько 02:12 за Києвом зі сторінки [Plugin Hub](https://cloud.orcaslicer.com/app/plugins/plugin-hub) в Orca Cloud.
Плагінів у каталозі 467. Назви й короткі відомості переглянуто в усіх, у таблиці — 106 (100 рядків, бо набори фактур зведено).
Джерело — лише тексти карток. Жоден плагін не встановлювався, код не перевірявся, тож «що робить» означає «що пише автор».
Оцінки корисності й складності — судження, а не заміри. S — дні, M — один–два тижні, L — більше.

## ТОП-10: корисне й легко зробити

1. **Повна ціна друку** (електрика, знос, брак, робота, націнка): вага й вартість філаменту по слотах уже рахуються в `crates/gcode/src/summary.rs` і `preview.rs`. **S**
2. **«Філаменту на котушці не вистачить»** перед друком: залишок слотів AMS уже читає `crates/lan/src/mqtt.rs`, а поради показує `device/preflight.rs` (грами треба ще вивести з відсотка залишку й ваги котушки). **S** Примітка: друк зараз іде лише із зовнішньої котушки, а її залишку Bambu не повідомляє. Тож має сенс разом із друком з AMS або власним обліком котушок.
3. **Звірка профілю з принтером Klipper** (швидкості, прискорення, межі з `printer.cfg`): крейт `moonraker` уже говорить із принтером, а `settings::guard` уміє показувати зауваження з виправленням. **M**
4. **Налаштування автора на мій принтер** під час відкриття чужого 3MF: основа — `geometry_import.rs` і `project_values.rs`. **S**
5. **Пауза чи зміна філаменту на вибраному шарі** (магніти, гайки, двоколірний напис): `project/src/side_files.rs` уже зберігає `custom_gcode_per_layer.xml`; спершу перевірити, що CLI обох рушіїв його застосовує. **M**
6. ~~Кнопка ▶ «програти друк» у Перегляді~~ — **уже є** (`preview.rs`, `toggle_playback`); звіт помилявся.
7. **Штифти й поділ завеликої моделі** після «Розрізати»: є `project/src/cut.rs` і CSG у крейті `geometry`. **M**
8. **Кишені під магніти й гайки та зміна діаметра отвору**: є вимірювання отворів (`viewer/src/measure`) і Manifold. **M**
9. **Генератор Gridfinity** (бокси й основи): примітиви вже будуються кодом у `project/src/primitives.rs`. **M**
10. **Нагадування про обслуговування принтера** за годинами надісланих на друк нарізок: час нарізки відомий, лічильник ляже в `preferences.rs`. **S**

Одразу за ними: «Результат калібрування → у профіль філаменту» (S) і «вушка» проти викривлення по кутах (S).

## Класне, але складне

1. **Фактури на поверхні** (BumpMesh): треба власне витиснення сітки з керуванням щільністю трикутників і переглядом.
2. **Неплоский друк**: переписування траєкторій і ризик удару соплом.
3. **Дугові та хвильові нависання**: потрібна зміна G-code або самого рушія, а ми його лише запускаємо.
4. **SVG і кольорові частини на криволінійній поверхні**: проєкція, стики на циліндрі, фарбування трикутників.
5. **Пошук MakerWorld і Printables у застосунку**: залежність від чужих неофіційних API та їхніх умов.
6. **Перевірка міцності (FEM)**: потрібна модель матеріалу й перевірка результатів на зламаних деталях.
7. **Повна інтеграція Spoolman**: двобічна синхронізація, профілі на котушку, списання лише після справжнього друку.
8. **Хмарні пульти Anycubic, Creality, Snapmaker**: закриті протоколи й нема принтерів для перевірки.
9. **«Живий» 3D-перегляд друку Klipper**: треба надійно зіставити позицію у файлі на принтері з нашою нарізкою.
10. **Генерація калібрувальних тестів**: кожен тест змінює параметри по висоті, і це треба підтвердити на обох рушіях і на залізі.

## Тупе або зайве

1. **Тамагочі-косатка** — не стосується друку.
2. **Музика на двигунах** — зношує принтер і потребує порожнього столу.
3. **Меми для фарбування** — розвага, не функція.
4. **Власний ШІ-чат у слайсері** — у нас є MCP, і людина користується своїм Claude.
5. **«Оптимізація в один клік»** без замірів — поради нема чим підтвердити.
6. **Чекліст із галочками** — перевірка за даними (preflight) корисніша.
7. **Калькулятор гальваніки** — дуже вузька задача.
8. **Лазерний режим** — інше обладнання й інша безпека.
9. **Prusa `.bgcode`** — принтерів Prusa ми не підтримуємо.
10. **Компенсація потоку й температури на кожному русі** — переписує G-code рушія без заліза для перевірки.

## Що показує популярність

Числа — суми підписок із карток. Великі значення каталог округлює («13.5k»), а групи зібрано пошуком за словами, тож суми приблизні.

1. **Увага зосереджена.** Усього 204 929 підписок; на перші 50 плагінів припадає 68 %. Медіана — 107, у 225 плагінів із 467 менш як 100 підписок, у 217 немає коментарів.
2. **Фактури — найбільший окремий запит.** BumpMesh Textures перший із 13 500 підписками; 12 плагінів із фактурами разом мають близько 24 000 (12 %).
3. **Підтримки, які легко відламати.** 12 плагінів про підтримки й ребра мають близько 20 900 підписок; чотири різні «Support Fins» стоять на 8 300, 5 200, 2 300 і 821.
4. **Облік котушок.** Близько 38 плагінів і 17 000 підписок: людям бракує відповіді «що в мене є і чи вистачить».
5. **Створити річ, не виходячи зі слайсера.** Лише чотири плагіни Gridfinity мають близько 15 000 підписок (Mintplate — 8 800, Gridfinity Generator — 5 900).
6. **Скільки це коштує.** Два Print Calculator мають 6 500 і 1 000 підписок; перший отримав 846 лайків, тобто кожен восьмий підписник.
7. **Принтери не від Bambu.** Керуванню присвячено багато дрібних плагінів (за словами в назві: Anycubic — 23, Creality — 15, Flashforge — 11, Snapmaker U1 — 9). Найбільше обговорюють друк Bambu без Developer Mode: 330 коментарів у плагіна persano проти 139 у наступного.

Окремо: автор [OrcaSlicer MCP](https://cloud.orcaslicer.com/app/plugins/plugin-hub/10e58a70) пише, що OrcaSlicer 2.6.0 матиме власний MCP-сервер, тож наша перевага тут скоротиться.

## Таблиця

«У нас»: **є** — готове, **частково** — є основа або близька функція, **нема** — не знайдено в коді.
«Ліцензія» — лише та, що названа в описі картки; код під AGPL/GPL не копіювати, брати тільки ідеї.
Тип «не вказано» означає, що на картці його нема (так виглядає, зокрема, частина агентів принтерів).

### Фактури поверхні

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [BumpMesh Textures](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3688fd9b-34ad-4446-bc55-7abaa7389dca) | xcaliburr | Набір карт висот із BumpMesh для функціональних фактур (хват, декор). | Textures | 13.5k / 1.5k | не видно | нема | 4 | L | Власне витиснення фактури по сітці — після простіших речей. |
| FHSL: три набори фактур ([1](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3d6d63b7-bee0-4b14-bbd1-4f977e4dbaa5), [2](https://cloud.orcaslicer.com/app/plugins/plugin-hub/39e01610-37b6-43e5-a950-bf5b40f1348b), [3](https://cloud.orcaslicer.com/app/plugins/plugin-hub/36c49e1e-b7f5-46ce-9f43-16b4e72fb55c)) | WeLizard | Тканини, «броня», дерево й камінь: 139 карт висот для Texture Displacement в OrcaSlicer. | Textures | 3.7k / 376; 2.8k / 262; 2.6k / 243 | не видно | нема | 3 | L | Має сенс лише разом із власним витисненням фактур. |
| SevenLabs: п’ять наборів фактур ([1](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5500a08a-3118-4e38-8739-55f3a3a4b4a4), [2](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5090f5c7-75b7-4e93-b917-a55d1ce0150e), [3](https://cloud.orcaslicer.com/app/plugins/plugin-hub/59ada939-15a3-4107-96bf-62c6cf99828f), [4](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5bc4c0dc-308f-43de-b6ca-20a44f0aff4e), [5](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5d9badc6-65e1-4710-8e44-fff7e5d752f4)) | sevenlabs3d | Карти висот 2048×2048 за темами (хват, кумико, косплей, макети, вази). | Textures | 397 / 33; 143 / 9; 118 / 6; 109 / 5; 107 / 4 | не видно | нема | 2 | L | Одна група з FHSL, окремо не копіювати. |
| [Meme Texture Pack](https://cloud.orcaslicer.com/app/plugins/plugin-hub/1846a5fc-0ea0-414f-bab2-c7111a28d524) | Wei Lun | Меми й картинки для фарбування по моделі. | Textures | 416 / 33 | не видно | нема | 1 | S | Не брати. |

### Підтримки й нависання

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [Support Fins](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3cd10985-cd22-4c03-a291-3aad496a0f5f) | Tommaso Bianchi | Окремий редактор відривних ребер: людина нахиляє деталь, ребра впікаються в сітку. | Script | 8.3k / 762 | MIT | є | 4 | M | Маємо Support Fins (`support_fins.rs`); варто порівняти зручність редактора. |
| [Support Fins](https://cloud.orcaslicer.com/app/plugins/plugin-hub/42520a1e-e6fd-47d6-956f-e18c2e108522) | Matthew Trahan | Ребра під нависаннями додаються під час нарізки й ідуть за моделлю. | Slicing-pipeline | 5.2k / 569 | не видно | частково | 4 | M | У нас ребра треба перегенерувати після повороту: додати авто-оновлення. |
| [Support Fins](https://cloud.orcaslicer.com/app/plugins/plugin-hub/329a86a0-951b-4c52-a215-ee07ecacfb1d) | Henry_Ul | Ті самі ребра, впечені в STL для будь-якого слайсера. | Script | 2.3k / 274 | не видно | є | 2 | S | Уже покрито. |
| [Arc + Wave Overhangs - 90° Overhangs without Supports](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3408ada1-7b45-45a2-9059-feb746a26496) | OSAZEE | Дугові й хвильові шляхи, щоб друкувати полиці на 90° без підтримок. | Slicing-pipeline | 3.5k / 358 | GPL-3.0 | нема | 4 | L | Це переписування G-code або справа рушія. |
| [Arc Overhang Pro](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3c638cc4-a84d-4c4d-8de9-e80f696e9b10) | Alberto | Дуги під нависанням, які потім відриваються (платна ліцензія після проби). | Slicing-pipeline | 357 / 48 | платна | нема | 3 | L | Не робити. |
| [Dorsal](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4631abe7-405a-42e5-8e6f-bf597c4e37ae) | Svetz Bowman | Тонкі ребра V/W під дрібними нависаннями (літери, пази). | Script | 397 / 42 | MIT | нема | 3 | M | Варіант нашого Support Fins, якщо проситимуть. |
| [Floating Regions](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4fb892a2-f12d-4679-a32a-57f1854315cd) | thrtnastrx | Показує в 3D, де матеріал висить у повітрі, без зміни пластини. | не вказано | 78 / 13 | не видно | частково | 4 | M | Підсвітити «острови» за нарізаним G-code або сіткою (`plate_checks.rs`). |
| [ADL Weak Spots](https://cloud.orcaslicer.com/app/plugins/plugin-hub/34b1da8d-47db-4a3b-9679-37a925962e64) | Alberto | Після нарізки шукає 21 вид слабких місць і пропонує виправлення. | Slicing-pipeline | 186 / 26 | платні функції | частково | 3 | L | Наш `settings::guard` перевіряє налаштування; геометричний аналіз шарів — окрема велика робота. |
| [LayerSim](https://cloud.orcaslicer.com/app/plugins/plugin-hub/397c9a63-1d5c-4128-a234-e53de26f1a20) | Maciej Bielecki | Розрахунок міцності методом скінченних елементів з урахуванням шарів і заповнення. | не вказано | 109 / 21 | плагін MIT OR Apache-2.0 | нема | 3 | L | Наукомістко, не беремо. |

### Геометрія, різання, кольори

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [Mesh Splitter](https://cloud.orcaslicer.com/app/plugins/plugin-hub/471f601b-6555-48b5-bd8b-3d5d3524b727) | Darin | Ділить одну сітку на кольорові частини, редагує їх і ріже завелику модель по пластинах. | Script | 3.1k / 376 | MIT | частково | 4 | M | Є «Розділити» й «Розрізати»; бракує вибору областей сітки мишею. |
| [Auto Split](https://cloud.orcaslicer.com/app/plugins/plugin-hub/593f1e1d-c9f9-42bb-ae56-361d0373865e) | User 95e405 | Сам ділить велику модель на секції, розкладає по пластинах, додає штифти. | не вказано | 1.7k / 190 | не видно | частково | 5 | M | Штифти й поділ під розмір столу поверх `project/src/cut.rs`. |
| [Color Split](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3f2d8111-07f1-446b-a91e-4dd396d5f47b) | Barış MERT | Ріже розфарбовану модель на деталі з замками за кольором. | Script | 1.1k / 120 | GPL-3.0-or-later | нема | 3 | L | Спершу потрібне читання й показ фарбування. |
| [SVG Multicolor](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5031b2c0-2972-481c-920a-d3eec7fe3358) | Israel Fernandes | SVG чи картинка стає кольоровими частинами на поверхні деталі. | Script | 1.2k / 129 | не видно | нема | 4 | L | Почати з плоского SVG на верхній грані (`manifold-csg`). |
| [3D Maker Generators](https://cloud.orcaslicer.com/app/plugins/plugin-hub/47ccbcef-0e30-4cdb-a78d-5a480ba2a88a) | GTECH3D | Генератори лотків, жетонів і брелоків із плаского малюнка. | не вказано | 2.0k / 208 | не видно | нема | 2 | M | Тематичні генератори не на часі. |
| [R3D LITHOPHANY](https://cloud.orcaslicer.com/app/plugins/plugin-hub/32711326-86b4-4b74-8b01-65b55345ccf2) | replicantes 3D | Літофанії з фото: плоскі, гнуті, циліндр, брелоки. | Script | 1.8k / 244 | не видно | нема | 3 | M | Простий власний генератор висот, якщо буде розділ «Створити». |
| [iDither](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4e8debf4-dee5-4fdb-a783-d8598831d3dc) | iDither | Повний колір із 4–5 ниток через пошарове змішування стінок. | Slicing-pipeline | 463 / 60 | не видно | нема | 2 | L | Залежить від багатоінструментальних принтерів. |
| [FitFix: Insert & Magnet Hole Fitter](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4887c1c7-4a8b-4028-92f1-ea03da093b63) | Aaron Phifer | Змінює розмір отворів і кишень під вставки, магніти, гайки. | Script | 703 / 73 | AGPL-3.0-only | нема | 5 | M | Вибрати отвір і задати діаметр: є вимірювання (`viewer/src/measure`) і CSG. |
| [Embedder](https://cloud.orcaslicer.com/app/plugins/plugin-hub/50673720-ff2d-494e-9f71-d7742770671b) | Heitor Ramon Ribeiro | Додає кишені під магніти, NFC і гайки й ставить паузу перед закриттям. | Script | 996 / 92 | не видно | нема | 4 | M | Разом із паузою на шарі. |
| [MagForge](https://cloud.orcaslicer.com/app/plugins/plugin-hub/55759785-848b-4abe-8942-3d4d456f3f01) | JaCaL | Знаходить магнітні отвори, підбирає магніти з бази, ставить паузу. | Slicing-pipeline | 151 / 16 | не видно | нема | 3 | M | Достатньо ручного вибору розміру. |
| [Insert Pause Wizard](https://cloud.orcaslicer.com/app/plugins/plugin-hub/31f59a7d-059b-4a4b-bfeb-df525b6e6547) | Bitrute | Знаходить закриті порожнини й сама ставить паузу на потрібному шарі. | Script, Slicing-pipeline | 193 / 43 | не видно | нема | 4 | M | Спершу ручна пауза з повзунка шарів. |
| [Holes-Fixer](https://cloud.orcaslicer.com/app/plugins/plugin-hub/32d900c6-ef84-46bc-98a9-91e55dae20fc) | User 2c7e33 | Перетворює горизонтальні отвори на краплеподібні чи з пласким верхом. | Script | 509 / 77 | не видно | нема | 4 | M | Гарна дія меню для отвору. |
| [Corner-Anchors](https://cloud.orcaslicer.com/app/plugins/plugin-hub/46349732-1a3d-4ef1-8ffd-21f46b0a6f44) | Burmese Monkey | Відривні «вушка» біля кутів і довгих стінок проти викривлення. | Slicing-pipeline | 123 / 18 | не видно | нема | 4 | S | Диски-вушка вже є як примітив: додати «Поставити по кутах». |
| [Non-Planar](https://cloud.orcaslicer.com/app/plugins/plugin-hub/303b49b9-6419-4c2e-87d3-ff3f7a895732) | AnteDfff5 | Неплоский друк: верхні поверхні й нахилені шари на звичайному Orca. | Slicing-pipeline | 1.5k / 245 | AGPL-3.0 | нема | 3 | L | Експериментально й ризиковано для принтера. |
| [Edit in Blender](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3fcef785-df37-4b9f-9ca9-95372c32efa5) | Andrey “Zed” Zaikin | Відправляє об’єкт у Blender і повертає правлену сітку. | Script | 538 / 50 | MIT | частково | 3 | S | Є стеження за файлом і SolidCraft: додати «Відкрити в іншій програмі». |
| [Organizer](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5bae3da1-7fcc-4cbd-ae25-53678e392d54) | Heitor Ramon Ribeiro | Розкладає за справжнім силуетом і заповнює пластину копіями. | Script | 1.1k / 139 | не видно | є | 2 | S | Є контурне розкладання й «Заповнити пластину копіями». |

### Генератори моделей

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [Mintplate : Gridfinity & OpenSCAD](https://cloud.orcaslicer.com/app/plugins/plugin-hub/34116d80-1599-4b6c-a577-28d205457fcf) | Yazdan | 351 параметрична модель (OpenSCAD), Gridfinity, корпуси, кріплення. | Script | 8.8k / 903 | AGPL-3.0-only (репозиторій) | нема | 4 | L | Не тягнути OpenSCAD: кілька власних генераторів. |
| [Gridfinity Generator](https://cloud.orcaslicer.com/app/plugins/plugin-hub/478421e8-4f48-456c-ac2d-3a4c924e28f4) | Jonas Merrell | Бокси й основи Gridfinity з параметрами. | Script | 5.9k / 527 | не видно | нема | 4 | M | Власний генератор у `project/src/primitives.rs`. |
| [3D Configurator - RigCAD](https://cloud.orcaslicer.com/app/plugins/plugin-hub/17294e61-9523-49c9-9568-4c50bca494ed) | RigCAD | 150+ параметричних дизайнів із сайту RigCAD у вкладці. | Script | 1.1k / 117 | плагін MIT | частково | 2 | M | Є «Редагувати в SolidCraft». |
| [Orca Gear Studio](https://cloud.orcaslicer.com/app/plugins/plugin-hub/59f49437-eb86-401c-b637-a0842e86070a) | Victor Fernandes | Конструктор шестерень з анімацією зачеплення. | Script | 1.3k / 166 | MIT | нема | 2 | M | Нішеве. |
| [Vase Maker](https://cloud.orcaslicer.com/app/plugins/plugin-hub/35f65650-690a-46e9-bd16-d0c280cdf664) | Dante x | Генератор ваз. | Script | 1.7k / 170 | MIT | нема | 2 | M | Нішеве. |
| [Orca Vase Studio](https://cloud.orcaslicer.com/app/plugins/plugin-hub/51603699-f020-468b-b722-595265e8a0a5) | Victor Fernandes | Вази, лотки й лампи з параметрами. | Script | 906 / 104 | MIT | нема | 2 | M | Нішеве. |
| [Mold Maker Lío](https://cloud.orcaslicer.com/app/plugins/plugin-hub/559b88a8-e1f9-4a53-b60e-7036f0b020e9) | Lío Impresión 3D | Форма для силікону з деталі: основа, рамка, об’єм і ціна силікону. | Script | 392 / 51 | MIT | нема | 3 | M | Цікаво після генераторів. |

### Котушки й облік філаменту

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [FilamentHub](https://cloud.orcaslicer.com/app/plugins/plugin-hub/34c1321c-7d46-4c5a-a8e9-f6c78fa9898e) | WeLizard | Сервіс матеріалів, профілів, котушок і розрахунку ціни (потрібен обліковий запис). | Script, Slicing-pipeline | 7.0k / 523 | не видно | частково | 3 | L | Є «Мої філаменти»; чужий сервіс не вбудовувати. |
| [Spooler](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5c523246-d53c-44bc-a129-fe2470da6368) | Heitor Ramon Ribeiro | Показує, чи вистачить філаменту: Spoolman, слоти принтера й вимоги пластини. | Script, Slicing-pipeline | 2.1k / 189 | GPL-3.0-only | нема | 5 | M | Почати з залишку AMS у перевірках перед друком. |
| [Spoolman](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3ad590dc-6698-4327-9005-12b977229ed2) | Zao Soula (zarque) | Котушки зі Spoolman стають профілями філаменту. | Script, Slicing-pipeline | 1.2k / 120 | не видно | нема | 3 | M | Крейт-клієнт Spoolman поруч із `moonraker`, коли буде попит. |
| [Spoolio](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3992f039-64b9-49eb-b34c-cf63b84fd581) | Dan | Менеджер котушок у стилі Bambu: тренди, сушіння, історія. | Script, Slicing-pipeline | 1.0k / 119 | не видно | нема | 3 | L | Забагато для слайсера. |
| [PipSpool - Spoolman Sync](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3673f4fa-5691-4fae-9f20-f2507bd74c30) | Donko | Синхронізація Spoolman з окремим профілем на кожну котушку. | не вказано | 942 / 101 | не видно | нема | 3 | M | Та сама інтеграція Spoolman. |
| [Spool Pool](https://cloud.orcaslicer.com/app/plugins/plugin-hub/456ed7c6-74c9-4519-ae3f-7f7c5cc81874) | NorCalTroy | Локальний облік котушок без сервера, списує витрату після експорту. | Slicing-pipeline | 710 / 71 | не видно | нема | 4 | M | Найпростіша форма обліку: залишок у «Моїх філаментах». |
| [Bambu Filament Manager](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3c5fccb6-d04f-4ab6-9b99-5b3eb7ddacb7) | Derpy Lermer | Бібліотека котушок з облікового запису Bambu й слоти AMS. | Script | 511 / 35 | не видно | частково | 3 | L | Стан AMS читаємо; хмарна бібліотека вимагає плагіна. |
| [AFC-tool-remap](https://cloud.orcaslicer.com/app/plugins/plugin-hub/36d1ec46-e6b7-4b6b-a521-9eb838789b1b) | Sims | Вибір фізичної лінії AFC для кожного філаменту перед відправкою. | Slicing-pipeline | 194 / 26 | не видно | частково | 3 | M | `lan/src/ams_map.rs` має співставлення; для Klipper додати пізніше. |

### Ціна й замовлення

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [Print Calculator](https://cloud.orcaslicer.com/app/plugins/plugin-hub/37381412-7c0d-43c2-8e99-666c3183897e) | Bitrute | Ціна продажу з G-code: матеріал, електрика, знос, брак, робота, націнка. | Script | 6.5k / 846 | не видно | частково | 5 | S | Є вага й вартість філаменту: додати решту статей (`gcode/src/summary.rs`). |
| [Print Calculator](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5f807b01-bfb8-4ad4-a77d-e85e337e4c7f) | Heitor Ramon Ribeiro | Те саме плюс канали продажу й нумеровані кошториси. | Script | 1.0k / 154 | не видно | частково | 4 | S | Достатньо статей витрат і копіювання. |
| [LayerCost](https://cloud.orcaslicer.com/app/plugins/plugin-hub/53179bd8-d2c2-4d44-85a0-d8de8da59092) | Erasmus Louw | Кошторис із PDF, логотипом і реквізитами. | Script, Slicing-pipeline | 72 / 9 | не видно | частково | 3 | M | PDF не потрібен, досить тексту й CSV. |
| [Job Sheet Lío](https://cloud.orcaslicer.com/app/plugins/plugin-hub/54613b35-6dbe-4442-ab0a-c07bafe5c2f1) | Lío Impresión 3D | Виробничий аркуш замовлення з картинкою пластини й повідомленням клієнту. | Script, Slicing-pipeline | 44 / 6 | не видно | частково | 3 | S | Є рендер пластини й «Фото»: кнопка «Аркуш замовлення». |

### Принтери: пульти й відправка

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [Persano's Bamboo Network Plugin](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5d35283e-0378-474d-8d3a-6d8f718fddeb) | santiago postorivo | Установник відкритого форку мережевого плагіна Bambu (хмара без Developer Mode). | Script | 7.2k / 884 | AGPL-3.0 | є | 4 | M | Уже є як явний вибір на Linux (`open_plugin.rs`). |
| [U1 Control](https://cloud.orcaslicer.com/app/plugins/plugin-hub/544a836a-bcbe-4517-ae33-90f33930682f) | Heitor Ramon Ribeiro | Підготовка друку Snapmaker U1, головки й стеження. | Script, Slicing-pipeline | 3.4k / 392 | GPL-3.0-only | частково | 3 | M | U1 на Klipper: базове керування дає наш Moonraker. |
| [SnapSend Cloud & LAN](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5dff8d2e-7860-49f3-9ca7-62f7fffbc31e) | ilix | Відправка на Snapmaker U1 через хмару чи LAN із вибором головок. | Slicing-pipeline | 2.6k / 332 | не видно | частково | 3 | M | Співставлення головок для Klipper. |
| [Set & Send](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5ff7e03e-bb1e-4bba-9c19-43ab523801e7) | LayerLabAustralia | Головки й параметри старту для U1, як у Snapmaker Orca. | Script, Slicing-pipeline | 1.6k / 271 | не видно | частково | 3 | M | Те саме. |
| [Snapmaker U1 Agent](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3234badf-d674-4a39-b19b-55d5ec4a949b) | Danny Zenger | Агент принтера U1: параметри старту, синхронізація слотів, камери. | не вказано | 336 / 36 | не видно | частково | 3 | M | Ідея: читати слоти філаменту з Moonraker. |
| [Kobra Control](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5d572581-28dc-4c72-a044-36a3d26f7982) | Heitor Ramon Ribeiro | Друк і стеження Anycubic, співставлення слотів ACE. | Script | 1.3k / 191 | GPL-3.0-only | нема | 2 | L | Без заліза не перевірити. |
| [Anycubic Cloud](https://cloud.orcaslicer.com/app/plugins/plugin-hub/44a40e8f-d6d7-4ccc-b554-f2c7a3a8777b) | Quantum Coders | Anycubic Cloud: стан, завантаження, керування, камера. | Script | 1.0k / 148 | MIT | нема | 2 | L | Не брати. |
| [Print Farm](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3d30ee0c-24ba-435e-ae23-6bbc76d8e949) | WeLizard | Одна панель усіх принтерів: Klipper, OctoPrint, Bambu LAN, черга нарізок. | Script | 468 / 61 | не видно | частково | 4 | M | Є кілька принтерів; додати сітку плиток з прогресом. |
| [Farm Send](https://cloud.orcaslicer.com/app/plugins/plugin-hub/48153d81-763e-41b1-b8d6-35c3be3c015b) | MikeL | Одна нарізка запускається на кількох принтерах відразу. | Script | 112 / 21 | не видно | нема | 3 | M | Корисно фермам; лише з явним підтвердженням на кожен принтер. |
| [Bambuddy Connect](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3798583d-222d-40a1-8746-36049cfaf834) | J G | Відправка пластин у Bambuddy з чергою. | не вказано | 590 / 74 | не видно | частково | 3 | M | Друк на віртуальний принтер Bambuddy вже працює через LAN. |
| [Z-Mod Printer Agent](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3db38fb1-efac-4077-962f-b93aef54766a) | ghzserg | Агент для Flashforge з Z-Mod через Moonraker. | не вказано | 289 / 47 | Apache-2.0 | частково | 2 | S | Перевірити, чи вистачає нашого Moonraker. |
| [Delayed Start](https://cloud.orcaslicer.com/app/plugins/plugin-hub/39073e29-da34-475c-a7ca-fc140b8dcb6e) | RomanK | Друк у заданий час: принтер чекає з вимкненим нагрівом. | не вказано | 47 / 6 | MIT | нема | 4 | S | Пауза в стартовому G-code (`G4`) для Klipper; перевіряти на залізі з людиною. |
| [Live Print](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4b7d9e34-6326-4119-a698-6c1fef8973e8) | Haskell Mackowski | Показує поточний друк Klipper у 3D за шарами. | Script | 189 / 27 | не видно | нема | 4 | M | Є переглядач G-code й стан Moonraker: позиція у файлі дає «живий» шар. |
| [G-code Splice](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4e99dd46-ca2c-4542-b7f0-a01e3c81159e) | ZACH WOOD | Те саме для будь-якого принтера: G-code з обраної висоти. | Slicing-pipeline | 46 / 4 | не видно | нема | 3 | L | Те саме. |
| [3D Printer Maintenance](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5cacb57d-f3b9-4b65-8e6b-213b25b74511) | Aleksandr Zhulaev | Лічить години друку й нагадує про змащення, сопло, чистку. | Script, Slicing-pipeline | 731 / 70 | не видно | нема | 4 | S | Лічильник годин на принтер у `preferences.rs`. |

### Пошук і бібліотеки моделей

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [MakerWorld Browser](https://cloud.orcaslicer.com/app/plugins/plugin-hub/31cfa5d7-826c-4a77-a82f-3d8fbfc7bda3) | Bitrute | MakerWorld прямо в слайсері з вибором профілю друку. | Script | 3.8k / 456 | не видно | нема | 4 | L | Офіційного API не видно; лишити відкриття завантаженого файлу. |
| [3D Model Search Engine](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3e89402d-6dfb-4520-a210-b5eec04eb34a) | Tommaso Bianchi | Пошук Printables і завантаження на пластину. | Script | 2.7k / 162 | MIT | нема | 3 | L | Залежить від чужого API. |
| [MeshScout - 3D Model Search Engine](https://cloud.orcaslicer.com/app/plugins/plugin-hub/432a96f7-2d26-483d-bbcc-bf032faacd07) | MeshScout | Пошук понад 10 млн моделей з 16 джерел, власна бібліотека. | Script | 2.0k / 151 | не видно | частково | 3 | L | Наша бібліотека локальна; чужий індекс не вбудовувати. |
| [PrintPal](https://cloud.orcaslicer.com/app/plugins/plugin-hub/42836d30-c460-4870-a90f-ee8e32b3413d) | PrintPal | Набір ШІ-генерації, пошуку, калькуляторів і порад. | Script | 4.2k / 390 | сторонні: Apache-2.0, MIT | нема | 2 | L | Комбайн, не брати. |
| [Local Model Library](https://cloud.orcaslicer.com/app/plugins/plugin-hub/547349b5-7598-40ba-80dc-bc7ed65e0aad) | JaCaL | Бібліотека моделей із вибраних тек, zip як теки. | не вказано | 744 / 75 | не видно | є | 3 | S | Є (`library.rs`); перевірити показ zip. |
| [Filament Saver](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5a0bc9ff-83a8-4830-acbf-5b7869d1f435) | Bounthi | Пропонує налаштування для економії філаменту й показує кожну зміну. | не вказано | 609 / 54 | MIT | частково | 3 | S | Можна кнопкою в `process_hints.rs` з показом різниці. |
| [MakerWorld Settings Importer](https://cloud.orcaslicer.com/app/plugins/plugin-hub/30696fde-3e88-4d58-8d5c-4adc234fac3d) | FleeceFlames | Переносить налаштування автора MakerWorld на ваш принтер. | Script | 802 / 78 | MIT | частково | 5 | S | Третій варіант у діалозі відкриття чужого 3MF (`geometry_import.rs`). |
| [Munch-3MF](https://cloud.orcaslicer.com/app/plugins/plugin-hub/387f19ba-91b9-46b5-af6e-98d6615a756a) | Dragg Dragg | Перетворює будь-який 3MF під ваш принтер і наявні кольори. | не вказано | 1.1k / 124 | GPL-3.0 | частково | 4 | M | Співставлення кольорів за CIEDE2000 уже є в `ams_map.rs`. |
| [ForgeBridge](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5c7d6265-a1f8-4295-9c0a-5a885ec63ea0) | Rodrigo Mass | Конвертує проєкти Bambu Studio під ваш принтер (через обліковий запис). | Script | 634 / 112 | не видно | частково | 3 | M | Та сама функція локально. |
| [MakerWorld Export](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3c19ed5a-669a-4fd2-9837-0de9c9bea0ba) | jaka grbac | Робить копію 3MF, яку приймає MakerWorld. | Script | 428 / 64 | не видно | частково | 3 | M | Перевірити, чи наш 3MF від Bambu-рушія приймається. |
| [BambuStudio Import](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3ac41c1f-2514-49b6-bd83-9b4c63a828bc) | Flexicano | Імпорт власних профілів із Bambu Studio. | не вказано | 497 / 41 | не видно | є | 3 | S | Є перенесення між рушіями (`settings/src/migration.rs`). |
| [PrintProfiles](https://cloud.orcaslicer.com/app/plugins/plugin-hub/306146a9-13d5-4e15-90d8-34008b24e1e5) | Tommaso Bianchi | Каталог профілів філаменту спільноти, накладаються на системні. | Script | 1.6k / 91 | MIT | нема | 3 | M | Потрібне надійне джерело; не зараз. |

### Калібрування

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [HackRetraction](https://cloud.orcaslicer.com/app/plugins/plugin-hub/321657ab-3c42-4f14-b8b0-b31d5a6de440) | FlowHack | Вежа ретракції з 16 відстанями на блок. | не вказано | 474 / 42 | не видно | нема | 3 | M | Ступінчаста вежа вже є: додати зміну параметра по висоті. |
| [OverCalibrated](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3af87ef2-92dc-48c9-983d-e8fa91252b08) | Martin Bost | 12 тестів за один друк кожен і запис результатів у профіль. | не вказано | 366 / 35 | AGPL-3.0 | нема | 4 | L | Генерація тестів велика; почати з форми «результат → профіль». |
| [Filament Calibrator](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3cdcde0d-d213-4938-8548-22341094aaa1) | Rey David Dominguez | Покроковий майстер 5 калібрувань з підказками значень. | Script | 255 / 24 | AGPL-3.0 | нема | 3 | M | Майстер-підказка без генерації тестів. |
| [Calibration Order](https://cloud.orcaslicer.com/app/plugins/plugin-hub/40a23c3d-4a29-4df4-93c5-1b2c40e05e07) | Minimal 3DP | Веде по калібруваннях по порядку й записує результат. | Script | 198 / 25 | MIT | нема | 4 | S | Форма «введіть виміряне» з записом у профіль філаменту. |

### Постобробка G-code

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [Smoothing Wall Speed Along Z Plugin](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5f796029-31f3-4be8-88ce-29a0cf2d6724) | santiago postorivo | Згладжує швидкість зовнішньої стінки по висоті. | Slicing-pipeline | 1.9k / 220 | GPL-3.0 | нема | 3 | M | Справа рушія: у Bambu Studio параметр уже є. |
| [orcaslicer-bricklayers](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4423cf91-249e-40fe-82ee-5a29e680a9ff) | Matt Taylor | Периметри «цеглинками» для міцності. | Slicing-pipeline | 874 / 114 | GPL-3 | нема | 3 | L | Не переписуємо G-code. |
| [Dynamic Flow Temp](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5e8d3425-234e-488e-8a09-c62d048597db) | JaCaL | Температура сопла за об’ємною витратою кожного руху. | Script, Slicing-pipeline | 738 / 101 | не видно | нема | 2 | L | Не робити. |
| [Flowpensator](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3afb8f4f-4bba-40d0-93f0-c97fed90fedb) | Userorca | Компенсує недоекструзію на великій витраті за замірами. | Script | 604 / 102 | не видно | нема | 2 | L | Не робити. |

### Перевірки, огляд, порівняння

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [PrintOptimizer](https://cloud.orcaslicer.com/app/plugins/plugin-hub/376574a2-15ce-4acb-b29b-119e25fbb892) | User e54cbd | Після нарізки радить, як прискорити друк і зекономити. | Script | 1.0k / 103 | не видно | частково | 2 | S | Без замірів поради порожні; маємо `process_hints.rs`. |
| [Print Advisor](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3f73f0ab-3934-4dbf-a21c-f93fac96995e) | FleeceFlames | Пояснює, чому друк може не вдатися, і пропонує оборотні виправлення. | Script | 526 / 35 | MIT | частково | 3 | M | Розширювати `guard.rs` перевірками геометрії. |
| [PrintDoctor](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3333a24c-9db0-42ec-bc5d-f0033e87d4d1) | User e54cbd | Довідник по 20 дефектах друку з порадами. | Script | 386 / 47 | не видно | нема | 3 | S | Сторінка «Що пішло не так» без ШІ. |
| [Orca Preflight](https://cloud.orcaslicer.com/app/plugins/plugin-hub/38240c90-61a8-475b-aa6c-17ef2bab5242) | Sickpoulp | Передполітна перевірка з поясненням для новачків. | Script | 91 / 10 | AGPL-3.0 | є | 3 | S | Є `preflight.rs` і «Зауваження». |
| [Changed Settings Inspector](https://cloud.orcaslicer.com/app/plugins/plugin-hub/12245223-2987-4f92-bd67-eb3448946a62) | BarmanR | Показує всі змінені відносно пресета значення. | Script | 770 / 56 | не видно | є | 3 | S | Є «Власні налаштування» і «Лише змінені». |
| [Klipper Sync](https://cloud.orcaslicer.com/app/plugins/plugin-hub/5621380b-f627-487c-ad1c-96d42da0822c) | ahmed bebars | Порівнює профіль із реальним `printer.cfg` Klipper і виправляє. | Script | 313 / 30 | не видно | нема | 5 | M | Moonraker віддає конфіг; дія «Звірити з принтером». |
| [Real G-code Playback](https://cloud.orcaslicer.com/app/plugins/plugin-hub/52e900c4-606b-466b-a412-c75f35eab384) | Nickchung | Програє нарізаний G-code у реальному часі з прискореннями. | Script | 545 / 56 | не видно | частково | 4 | S | Є повзунок рухів і `gcode/src/time.rs`: кнопка ▶. |
| [Electroplating Calculator](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4dc8ab92-106b-4dd6-be21-288fb2d50d65) | kbbai Kula-Bisbee-Bell | Площа поверхні й струм для гальваніки. | Script | 82 / 23 | GPL-3.0-or-later | нема | 1 | S | Не брати. |

### ШІ-помічники

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [OrcaSlicer MCP](https://cloud.orcaslicer.com/app/plugins/plugin-hub/10e58a70-8df5-4c64-a838-8ea11574979d) | Max Ellis | MCP-сервер Orca: агент налаштовує друк; автор пише, що Orca 2.6.0 матиме власний. | Script | 1.7k / 198 | не видно | є | 5 | S | Вже є (`crates/mcp`). |
| [PrintPurr AI](https://cloud.orcaslicer.com/app/plugins/plugin-hub/1198163d-6477-4308-8294-73c8ca651b76) | OrcaCloud dev | Чат-помічник, який бачить модель і пресети. | не вказано | 1.6k / 123 | не видно | є | 2 | L | Те саме дає наш MCP з Claude. |
| [FlowSlice AI](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3453f12e-d2d7-4ba6-ac05-6233918d990d) | FlowHack | ШІ-інженер: дефекти, калібрування, історія друку. | не вказано | 1.0k / 72 | не видно | є | 2 | L | Свій чат не робити. |
| [Meshy](https://cloud.orcaslicer.com/app/plugins/plugin-hub/4c082e1a-1b4d-4171-b13e-993d060e1020) | Meshy | Генерація 3D-моделей із тексту й фото (платні кредити Meshy). | Script | 1.0k / 144 | не видно | нема | 2 | L | Чужий платний сервіс. |
| [OrcaGen](https://cloud.orcaslicer.com/app/plugins/plugin-hub/37afa4b8-38bb-4591-bd01-c5d853695467) | Alberto | Будує профілі філаменту й процесу та лагодить за дефектом (частково платно). | Script | 991 / 109 | платні функції | частково | 3 | L | Покрито «Зауваженнями» й MCP. |
| [Orca AI Optimizer Pro](https://cloud.orcaslicer.com/app/plugins/plugin-hub/52048b51-85a8-4c9b-bb73-5eb1b0c5f211) | sevenlabs3d | «Оптимізація в один клік» фізичним рушієм плюс ШІ. | Script | 970 / 119 | не видно | частково | 2 | L | Непрозорі поради. |

### Інше

| Назва | Автор | Що робить | Тип | Підписники / лайки | Ліцензія | У нас | Корисність | Складність | Порада |
|---|---|---|---|---|---|---|---|---|---|
| [Laserca](https://cloud.orcaslicer.com/app/plugins/plugin-hub/3723147b-c645-4a30-9ba8-a129893f7e50) | CICHR | Лазерний режим для принтерів із лазерною головкою. | Script | 172 / 32 | не видно | нема | 1 | L | Не брати. |
| [Motor Music](https://cloud.orcaslicer.com/app/plugins/plugin-hub/34a759ca-40e0-4efd-88ec-2781f65a24f4) | Barış MERT | Грає MIDI кроковими двигунами X1C. | не вказано | 15 / 2 | GPL-3.0-or-later | нема | 1 | S | Не брати. |
| [Orcagotchi](https://cloud.orcaslicer.com/app/plugins/plugin-hub/1ecfb6f4-e152-4aa2-bc03-df6d92960dcc) | HANIP | Тамагочі-косатка поруч із 3D-видом. | Script | 85 / 16 | не видно | нема | 1 | M | Не брати. |

## Чого не перевірено

- Сторінки окремих плагінів і коментарі не читалися: повний опис є вже на картці каталогу.
- Репозиторії плагінів не відкривалися, тому ліцензії не звірені з файлами `LICENSE`.
- Наявність функцій у нас перевірено пошуком по коду, без запуску застосунку.
