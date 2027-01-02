# winget: мітка Validation-Executable-Error

Стан на 2027-01-02, запит [winget-pkgs#507964](https://github.com/microsoft/winget-pkgs/pull/507964)
(0.2.0, відкрив `spectopo`).

## Причина

`slicenv.exe` і `slicenv-mcp.exe` не стартують у чистій Windows без Microsoft Visual C++
Redistributable: код `-1073741515` = `0xC0000135` (`STATUS_DLL_NOT_FOUND`). До нашого коду справа не
доходить, тож GPU, дисплей і stdin тут ні до чого. Те саме станеться в будь-кого без цього runtime,
хоч би звідки взяли 0.2.0: з інсталятора чи zip.

## Докази

- Журнали прогонів 1–5 (`https://cdn.winget.microsoft.com/artifacts/WinGetSvc-Validation-507964-<n>-artifacts.zip`,
  посилання в перевірці «10. Validation Completed», живуть 30 днів). `exeruninfo.json` і
  `InstallationClient*.txt`: обидва exe щоразу `-1073741515`, для 0.1.8 і 0.2.0, `user` і `machine`.
- Імпорти релізних exe 0.2.0: з бібліотек, яких немає в самій Windows, лише `MSVCP140.dll`,
  `VCRUNTIME140.dll`, `VCRUNTIME140_1.dll`. Імені DLL журнал не називає, це висновок з імпортів.
- Wine без цих трьох DLL: `c0000135`, бракує саме їх. З ними поруч з exe: обидва `--version` — код 0.
- Перший прогін (0.1.8) теж мав обидві помилки, але пройшов: у тому ж списку `OneDriveSetup.exe`
  отримав `Pass`. Схоже, досить однієї успішної програми; у документації цього правила немає.

## Мітка й стан запиту

- Мітка означає, що програма після встановлення не знайшлася, не запустилася або повернула
  неочікуваний код. Зняти її може лише адміністратор winget-pkgs, не модератор спільноти
  ([ValidationFailureGuide](https://github.com/microsoft/winget-pkgs/blob/master/doc/ValidationFailureGuide.md)).
- Через неї немає `Validation-Completed`, тож злиття стоїть. Запит чекає на адміністратора.
- `Policy-Test-1.2` — окреме: чужі торгові марки в описі (`Targeted Brand`). Її вже знято винятком.

## Маніфест 0.2.0

- SHA256, `InstallerType: inno`, x64, `ProductCode`, ліцензія й посилання правильні. Вкладених файлів
  і псевдонімів для `inno` не потрібно.
- **Бракує** залежності від VC++ runtime:

  ```yaml
  Dependencies:
    PackageDependencies:
    - PackageIdentifier: Microsoft.VCRedist.2015+.x64
  ```

- Дрібниця: `LicenseUrl` веде на `HEAD`, а не на тег `v0.2.0`. Опис запиту досі про 0.1.8.

## Зроблено для 0.3.0

- `tools/package-windows.ps1` кладе чотири DLL з Visual Studio поруч з exe (0.3.0 імпортує
  ще `MSVCP140_1.dll`, якої 0.2.0 не мала), тож вони є і в zip, і в
  інсталяторі. Якщо exe імпортує ще якусь DLL VC++, пакування зупиниться. CI перевіряє їх у zip.
  Статичний CRT неможливий: шим хмари ділить купу з плагіном Bambu (`crates/cloud/build.rs`).
- `slicenv-mcp` із закритим stdin завершується з кодом 0. Досі був 1, і після виправлення DLL
  перевірка могла б упасти вже на ньому.

Залежність у маніфесті для 0.3.0 не потрібна.

## Не перевірено

- Нове пакування на Windows не запускалося: перевірено синтаксис скрипта й пошук DLL на hometop.
  Перед релізом потрібен `package-cross.yml` і запуск у Windows Sandbox без VC++ Redistributable.
- Чи стартує вікно `slicenv.exe` у віртуальній машині перевірки без GPU. Якщо рендерер не створиться,
  код виходу буде 1.
- Чи ставить перевірка залежності з маніфесту: у журналі `winget install` має `--skip-dependencies`.

## Власникові

1. Випустити 0.3.0 з цією правкою і сказати авторові запиту, що її краще подати замість 0.2.0.
2. За бажання залишити коментар нижче: він називає причину, якої в запиті ніхто не написав.

> I maintain Slicenv. The executable error is a real problem on our side: both `slicenv.exe` and
> `slicenv-mcp.exe` exit with -1073741515 (0xC0000135, DLL not found) in the validation logs, because
> the 0.2.0 installer does not include the Visual C++ runtime they need.
>
> @spectopo, for 0.2.0 the manifest would need a dependency on `Microsoft.VCRedist.2015+.x64`. The next
> release, 0.3.0, will ship the runtime DLLs next to the executables, so it won't need that. If you'd
> rather wait and update this PR to 0.3.0, that's fine with me. Thanks for packaging it.
