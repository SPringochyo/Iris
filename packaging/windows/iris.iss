#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

[Setup]
AppId={{8E9A74D2-3E49-4B46-A7D5-67A7F587841C}
AppName=Iris
AppVersion={#MyAppVersion}
AppVerName=Iris {#MyAppVersion}
AppPublisher=Iris Contributors
VersionInfoVersion={#MyAppVersion}
VersionInfoProductName=Iris
VersionInfoDescription=Iris Setup
DefaultDirName={autopf}\Iris
DefaultGroupName=Iris
AllowNoIcons=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=iris-windows-x86_64-setup
SetupIconFile=..\..\packaging\iris.ico
UninstallDisplayIcon={app}\iris.ico,0
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ChangesAssociations=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[CustomMessages]
english.OptionalComponentsGroup=Optional components:
russian.OptionalComponentsGroup=Дополнительные компоненты:
english.InstallLibreOfficeTask=Install LibreOffice (optional, for full DOCX/PPTX layout)
russian.InstallLibreOfficeTask=Установить LibreOffice (опционально, для полной вёрстки DOCX/PPTX)
english.InstallingLibreOfficeMsg=Installing optional LibreOffice...
russian.InstallingLibreOfficeMsg=Установка дополнительного LibreOffice...

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "install_libreoffice"; Description: "{cm:InstallLibreOfficeTask}"; GroupDescription: "{cm:OptionalComponentsGroup}"; Flags: unchecked; Check: CanOfferLibreOfficeInstall

[Files]
Source: "..\..\target\release\iris.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\win-deps\pdfium.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\win-deps\PDFIUM-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\packaging\iris.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\packaging\windows\uninstall-full.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\packaging\windows\update.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\packaging\windows\install-libreoffice.ps1"; DestDir: "{tmp}"; Flags: ignoreversion deleteafterinstall
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Iris"; Filename: "{app}\iris.exe"; IconFilename: "{app}\iris.ico"
Name: "{group}\{cm:UninstallProgram,Iris}"; Filename: "{uninstallexe}"; IconFilename: "{app}\iris.ico"
Name: "{autodesktop}\Iris"; Filename: "{app}\iris.exe"; IconFilename: "{app}\iris.ico"; Tasks: desktopicon

[Registry]
; App Paths (allows launching "iris" via Win+R / ShellExecute)
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\iris.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\iris.exe"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\iris.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"

; ProgID for "Open with" & Windows Default Apps (does not override existing defaults)
Root: HKA; Subkey: "Software\Classes\Iris.Document"; ValueType: string; ValueName: ""; ValueData: "Iris Document"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Iris.Document"; ValueType: string; ValueName: "FriendlyTypeName"; ValueData: "Iris Document"
Root: HKA; Subkey: "Software\Classes\Iris.Document\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\iris.ico,0"
Root: HKA; Subkey: "Software\Classes\Iris.Document\shell\open"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Iris"
Root: HKA; Subkey: "Software\Classes\Iris.Document\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\iris.exe"" ""%1"""

; Register in Windows "Open with" Applications list
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "Iris"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\iris.ico,0"
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\iris.exe"" ""%1"""

; Document extensions shown in "Open with"
Root: HKA; Subkey: "Software\Classes\.pdf\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.djvu\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.djv\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.md\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.markdown\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.mdown\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.mkd\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.mkdn\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.docx\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.pptx\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.xlsx\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.txt\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.text\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue
Root: HKA; Subkey: "Software\Classes\.log\OpenWithProgids"; ValueType: none; ValueName: "Iris.Document"; Flags: uninsdeletevalue

; SupportedTypes under Applications\iris.exe (documents + common source/text files)
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".pdf"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".djvu"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".djv"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".md"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".markdown"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".mdown"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".mkd"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".mkdn"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".docx"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".pptx"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".xlsx"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".txt"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".text"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".log"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".rs"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".py"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".js"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".ts"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".tsx"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".jsx"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".json"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".toml"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".yaml"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".yml"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".c"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".h"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".cpp"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".hpp"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".go"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".java"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".sh"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".ps1"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".xml"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".html"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".css"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".sql"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".ini"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\Applications\iris.exe\SupportedTypes"; ValueType: string; ValueName: ".conf"; ValueData: ""

; RegisteredApplications + Capabilities for Windows Settings -> Default Apps
Root: HKA; Subkey: "Software\Iris"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Iris\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Iris"
Root: HKA; Subkey: "Software\Iris\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Desktop document and e-book reader"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pdf"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".djvu"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".djv"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".md"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".markdown"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mdown"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkd"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkdn"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".docx"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pptx"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".xlsx"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".txt"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".text"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\Iris\Capabilities\FileAssociations"; ValueType: string; ValueName: ".log"; ValueData: "Iris.Document"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Iris"; ValueData: "Software\Iris\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{tmp}\install-libreoffice.ps1"""; StatusMsg: "{cm:InstallingLibreOfficeMsg}"; Tasks: install_libreoffice; Flags: waituntilterminated
Filename: "{app}\iris.exe"; Description: "{cm:LaunchProgram,Iris}"; Flags: nowait postinstall skipifsilent

[Code]
function HasLibreOffice(): Boolean;
begin
  Result :=
    FileExists(ExpandConstant('{commonpf64}\LibreOffice\program\soffice.exe')) or
    FileExists(ExpandConstant('{commonpf32}\LibreOffice\program\soffice.exe')) or
    FileExists(ExpandConstant('{localappdata}\Programs\LibreOffice\program\soffice.exe'));
end;

function CanOfferLibreOfficeInstall(): Boolean;
begin
  Result := not HasLibreOffice();
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  LocalDataDir: string;
  RoamingDataDir: string;
  RemoveData: Boolean;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    LocalDataDir := ExpandConstant('{localappdata}\Iris');
    RoamingDataDir := ExpandConstant('{userappdata}\Iris');
    if DirExists(LocalDataDir) or DirExists(RoamingDataDir) then
    begin
      // Silent uninstall is used by in-place upgrades and helper scripts; keep
      // user library/settings/cache unless a full wipe is requested explicitly.
      if UninstallSilent then
        RemoveData := False
      else
        RemoveData := MsgBox(
          'Remove all Iris library data, settings, and cache folders (' + LocalDataDir + ')?',
          mbConfirmation,
          MB_YESNO
        ) = IDYES;

      if RemoveData then
      begin
        if DirExists(LocalDataDir) then
          DelTree(LocalDataDir, True, True, True);
        if DirExists(RoamingDataDir) then
          DelTree(RoamingDataDir, True, True, True);
      end;
    end;
  end;
end;
