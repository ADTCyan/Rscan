; Script Inno Setup 6 multilingue (FR / EN / ES / DE) pour Rscan

#define MyAppName "Rscan"
#define MyAppVersion "0.2.3"
#define MyAppPublisher "ADT"
#define MyAppURL "https://github.com/ADTCyan/Rscan"
#define MyAppExeName "Rscan.exe"

[Setup]
AppId={{8F9E4A32-7B2C-4D6A-9E15-3C8B21F40A71}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}
AppUpdatesURL={#MyAppURL}
AppComments=Lightweight native Windows document scanner in Rust
VersionInfoCompany={#MyAppPublisher}
VersionInfoCopyright=Copyright (c) {#MyAppPublisher}
VersionInfoProductName={#MyAppName}
VersionInfoDescription=Rscan — Document Scanner
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
ShowLanguageDialog=yes
UsePreviousLanguage=no
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=Rscan-Setup-{#MyAppVersion}
SetupIconFile=..\assets\rscan.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName} — Document Scanner
WizardStyle=modern
Compression=lzma2/ultra64
SolidCompression=yes
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"

[CustomMessages]
english.ShortcutComment=Scan documents quickly from your printer
french.ShortcutComment=Numériser des documents rapidement depuis votre imprimante
spanish.ShortcutComment=Escanea documentos rápidamente desde tu impresora
german.ShortcutComment=Dokumente schnell von Ihrem Drucker scannen

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "..\target\release\rscan.exe"; DestDir: "{app}"; DestName: "{#MyAppExeName}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Comment: "{cm:ShortcutComment}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon; Comment: "{cm:ShortcutComment}"

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#MyAppExeName}"; Flags: nowait skipifnotsilent

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
var
  CfgDir: string;
  LangFile: string;
begin
  if (CurStep = ssPostInstall) and (not WizardSilent) then
  begin
    CfgDir := ExpandConstant('{userappdata}\Rscan');
    ForceDirectories(CfgDir);
    LangFile := CfgDir + '\installer_lang.txt';
    SaveStringToFile(LangFile, ActiveLanguage, False);
  end;
end;
