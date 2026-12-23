; Inno Setup 6: інсталятор Slicenv для Windows (без підпису). Збирає tools/package-windows.ps1:
;   iscc /DAppVersion=0.1.0 /DSourceDir=dist\slicenv-0.1.0-x86_64-windows /DOutputDir=dist ^
;        /DOutputBase=slicenv-0.1.0-x86_64-windows-setup packaging\windows\slicenv.iss
; Встановлення для поточного користувача без прав адміністратора (PrivilegesRequired=lowest);
; у діалозі можна вибрати «для всіх» (Program Files).
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #error SourceDir не задано
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef OutputBase
  #define OutputBase "slicenv-setup"
#endif

[Setup]
; Стабільний AppId: за ним Windows знаходить попередню установку при оновленні.
AppId={{6F0E1B8C-3D7A-4C52-9B1E-5A2F6C9D7E41}
AppName=Slicenv
AppVersion={#AppVersion}
AppPublisher=Borys Kharchenko
AppPublisherURL=https://github.com/arximus88/slicenv
DefaultDirName={autopf}\Slicenv
DefaultGroupName=Slicenv
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile={#SourceDir}\LICENSE.txt
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBase}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\slicenv.exe
; Відносно теки цього скрипту. Той самий .ico вбудовано в slicenv.exe (crates/app/build.rs).
SetupIconFile=..\..\crates\app\assets\app\slicenv.ico
; Провідник перечитує асоціації файлів після встановлення й видалення.
ChangesAssociations=yes
; Підпис: SignTool=... — див. packaging/README.md, розділ «Підпис».

[Languages]
Name: "ukrainian"; MessagesFile: "compiler:Languages\Ukrainian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
ukrainian.FileAssoc=Додати Slicenv у «Відкрити за допомогою» для .3mf, .stl і .gcode
english.FileAssoc=Add Slicenv to "Open with" for .3mf, .stl and .gcode
ukrainian.FileTypes=Типи файлів:
english.FileTypes=File types:

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "fileassoc"; Description: "{cm:FileAssoc}"; GroupDescription: "{cm:FileTypes}"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
; AppUserModelID — той самий, що ставить процес (APP_ID у crates/app/src/main.rs): інакше
; закріплений ярлик і відкрите вікно — дві окремі кнопки на панелі завдань.
Name: "{group}\Slicenv"; Filename: "{app}\slicenv.exe"; AppUserModelID: "app.borys.slicenv"
Name: "{autodesktop}\Slicenv"; Filename: "{app}\slicenv.exe"; AppUserModelID: "app.borys.slicenv"; Tasks: desktopicon

[Registry]
; Ті самі ключі, що й перемикач «Відкривати файли в Slicenv» у застосунку
; (crates/app/src/file_assoc.rs). HKA — HKCU для поточного користувача, HKLM для всіх.
; Програму за замовчуванням не змінюємо: лише «Відкрити за допомогою».
Root: HKA; Subkey: "Software\Classes\Slicenv.Model"; ValueType: string; ValueData: "3D model (Slicenv)"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Slicenv.Model\DefaultIcon"; ValueType: string; ValueData: "{app}\slicenv.exe,0"; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Slicenv.Model\shell\open\command"; ValueType: string; ValueData: """{app}\slicenv.exe"" ""%1"""; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Slicenv.GCode"; ValueType: string; ValueData: "G-code (Slicenv)"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Slicenv.GCode\DefaultIcon"; ValueType: string; ValueData: "{app}\slicenv.exe,0"; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Slicenv.GCode\shell\open\command"; ValueType: string; ValueData: """{app}\slicenv.exe"" ""%1"""; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\.3mf\OpenWithProgids"; ValueType: string; ValueName: "Slicenv.Model"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\.stl\OpenWithProgids"; ValueType: string; ValueName: "Slicenv.Model"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\.gcode\OpenWithProgids"; ValueType: string; ValueName: "Slicenv.GCode"; ValueData: ""; Flags: uninsdeletevalue; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Applications\slicenv.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Slicenv"; Flags: uninsdeletekey; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Applications\slicenv.exe\DefaultIcon"; ValueType: string; ValueData: "{app}\slicenv.exe,0"; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Applications\slicenv.exe\shell\open\command"; ValueType: string; ValueData: """{app}\slicenv.exe"" ""%1"""; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Applications\slicenv.exe\SupportedTypes"; ValueType: string; ValueName: ".3mf"; ValueData: ""; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Applications\slicenv.exe\SupportedTypes"; ValueType: string; ValueName: ".stl"; ValueData: ""; Tasks: fileassoc
Root: HKA; Subkey: "Software\Classes\Applications\slicenv.exe\SupportedTypes"; ValueType: string; ValueName: ".gcode"; ValueData: ""; Tasks: fileassoc

; «Запускати разом із системою» вмикає сам застосунок (crates/app/src/background/autostart.rs);
; інсталятор лише прибирає запис за собою.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Slicenv"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\slicenv.exe"; Description: "{cm:LaunchProgram,Slicenv}"; Flags: nowait postinstall skipifsilent
