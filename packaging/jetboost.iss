; Inno Setup script for the Windows installer. Built by packaging/package.sh:
;   iscc /DAppVersion=0.1.0 /DSourceExe=path\to\jetboost.exe /DBrowserExe=path\to\jetboost-browser.exe /DOutDir=dist packaging\jetboost.iss
#define AppName "Jetboost"

[Setup]
AppId={{5E0C8B7A-5B7E-4F2B-9C47-1B5D7A3E9F21}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=ReallyFloppyPenguin
AppPublisherURL=https://github.com/ReallyFloppyPenguin/jetboost
AppSupportURL=https://github.com/ReallyFloppyPenguin/jetboost/issues
DefaultDirName={localappdata}\Programs\Jetboost
DefaultGroupName=Jetboost
DisableProgramGroupPage=yes
; installs for the current user only: no admin prompt
PrivilegesRequired=lowest
OutputDir={#OutDir}
OutputBaseFilename=Jetboost-{#AppVersion}-windows-x64-setup
SetupIconFile=icon.ico
UninstallDisplayIcon={app}\jetboost.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesEnvironment=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "addtopath"; Description: "Add jetboost to PATH (to run ""jetboost ."" from a terminal)"

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BrowserExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Jetboost"; Filename: "{app}\jetboost.exe"
Name: "{autodesktop}\Jetboost"; Filename: "{app}\jetboost.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\jetboost.exe"; Description: "Start Jetboost"; Flags: nowait postinstall skipifsilent

[Code]
function NeedsAddPath(Dir: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Path) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';') = 0;
end;
