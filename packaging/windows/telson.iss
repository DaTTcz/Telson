; Instalátor Telsonu pro Windows (Inno Setup 6) – sestavuje ho workflow:
;   iscc /DVersion=0.1.0 /DSource=dist\Telson packaging\windows\telson.iss
; Instalace do profilu uživatele (bez práv správce), aby šla samo-aktualizace:
; Telson pozná instalátor podle unins000.exe vedle programu (update.rs)
; a při nové verzi stáhne a spustí nový instalátor.

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Source
  #define Source "..\..\dist\Telson"
#endif

[Setup]
AppId={{6B0C7A8E-3F2D-4E5B-9C1A-7E4D2B8F1A60}
AppName=Telson
AppVersion={#Version}
AppPublisher=David Trubka (DaTT.cz)
AppPublisherURL=https://github.com/DaTTcz/Telson
DefaultDirName={localappdata}\Programs\Telson
DefaultGroupName=Telson
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir=..\..\dist
OutputBaseFilename=Telson-setup-x86_64
SetupIconFile=..\..\assets\icon\telson.ico
UninstallDisplayIcon={app}\telson.exe
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
LicenseFile=..\..\LICENSE.md

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "czech"; MessagesFile: "compiler:Languages\Czech.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Telson"; Filename: "{app}\telson.exe"
Name: "{autodesktop}\Telson"; Filename: "{app}\telson.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\telson.exe"; Description: "{cm:LaunchProgram,Telson}"; Flags: nowait postinstall skipifsilent
