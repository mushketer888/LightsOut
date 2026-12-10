; Inno Setup: per-user install, no admin rights.
; Build: iscc /DAppVersion=0.2.0 installer\lights-out.iss
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{6B1F6C2E-3B0E-4E52-9C3E-1A7F5D0C9A11}
AppName=LightsOut
AppVersion={#AppVersion}
AppPublisher=LightsOut
DefaultDirName={autopf}\LightsOut
DefaultGroupName=LightsOut
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=LightsOut-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\lights-out.exe

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "fr"; MessagesFile: "compiler:Languages\French.isl"
Name: "ar"; MessagesFile: "compiler:Languages\Arabic.isl"
; Not part of the Inno Setup 6 install: the file lives in the source tree
; (community translation), vendored here so the setup can offer Chinese too.
Name: "zh"; MessagesFile: "ChineseSimplified.isl"

[Messages]
en.FinishedLabel=Setup has finished installing [name] on your computer.%n%nWindows startup is managed in LightsOut settings and applied when the app runs.
ru.FinishedLabel=Установка [name] на ваш компьютер завершена.%n%nАвтозапуск Windows управляется в настройках LightsOut и применяется при запуске приложения.
es.FinishedLabel=Setup ha terminado de instalar [name] en su equipo.%n%nEl inicio de Windows se gestiona en la configuración de LightsOut y se aplica al ejecutar la aplicación.
fr.FinishedLabel=L'installation de [name] sur votre ordinateur est terminée.%n%nLe démarrage de Windows est géré dans les paramètres de LightsOut et appliqué au lancement de l'application.
ar.FinishedLabel=اكتملت تثبيت [name] على جهازك.%n%nيُدار بدء تشغيل Windows من إعدادات LightsOut ويُطبَّق عند تشغيل التطبيق.
zh.FinishedLabel=安装程序已完成 [name] 的安装。%n%nWindows 启动项在 LightsOut 设置中管理，并在应用运行时生效。

[CustomMessages]
en.DesktopIconTask=Create a desktop shortcut
ru.DesktopIconTask=Ярлык на рабочем столе
es.DesktopIconTask=Crear un acceso directo en el escritorio
fr.DesktopIconTask=Créer un raccourci sur le Bureau
ar.DesktopIconTask=إنشاء اختصار على سطح المكتب
zh.DesktopIconTask=创建桌面快捷方式
en.RunApp=Launch LightsOut
ru.RunApp=Запустить LightsOut
es.RunApp=Iniciar LightsOut
fr.RunApp=Lancer LightsOut
ar.RunApp=تشغيل LightsOut
zh.RunApp=启动 LightsOut

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIconTask}"; Flags: unchecked

[Files]
Source: "..\target\release\lights-out.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\LightsOut"; Filename: "{app}\lights-out.exe"
Name: "{autodesktop}\LightsOut"; Filename: "{app}\lights-out.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\lights-out.exe"; Description: "{cm:RunApp}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM lights-out.exe"; Flags: runhidden; RunOnceId: "KillApp"

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'LightsOut');
end;
