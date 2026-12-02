; Inno Setup script. Build with installer\windows\build.ps1, which passes the
; version from Cargo.toml. To rename the app, change these defines (and
; src/brand.rs plus Cargo.toml).

#define AppName "Roomhop"
#define AppBin "roomhop"
#define AppExe "roomhop.exe"
#define AppPublisher "cynbun"
#ifndef BinDir
  #define BinDir "..\..\target\release"
#endif
#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

[Setup]
AppId={{3C1E8A52-7D4B-4F0E-9B6A-2E5D8C41F7A3}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
; Per-user install, no admin prompt (only the optional firewall rule asks).
PrivilegesRequired=lowest
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
OutputDir=..\..\dist
OutputBaseFilename={#AppBin}-{#AppVersion}-setup
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes

[Tasks]
Name: "autostart"; Description: "Start {#AppName} with Windows"; GroupDescription: "Options:"
Name: "firewall"; Description: "Let phones and tablets on my home network connect (adds a Windows Firewall rule for {#AppName} on private networks only; Windows asks for admin rights)"; GroupDescription: "Phone access:"
Name: "desktopicon"; Description: "Desktop shortcut"; GroupDescription: "Options:"; Flags: unchecked

[Files]
Source: "{#BinDir}\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
; Console companion: typing "roomhop" in a terminal runs this first.
Source: "{#BinDir}\{#AppBin}-cli.exe"; DestDir: "{app}"; DestName: "{#AppBin}.com"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion isreadme
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\{#AppName} settings"; Filename: "{app}\{#AppExe}"; Parameters: "settings"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Registry]
; Same value name the app's own "Start with Windows" switch uses.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#AppName}"; ValueData: """{app}\{#AppExe}"""; Tasks: autostart; Flags: uninsdeletevalue

; Also remove it when it was switched on in the app's settings instead.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "{#AppName}"; Flags: uninsdeletevalue dontcreatekey

[Run]
; Only when ticked: one inbound rule (an older one is replaced), this program only, private networks only.
Filename: "{cmd}"; Parameters: "/S /C ""netsh advfirewall firewall delete rule name=""{#AppName} phone access"" & netsh advfirewall firewall add rule name=""{#AppName} phone access"" dir=in action=allow protocol=TCP profile=private program=""{app}\{#AppExe}"""""; Verb: "runas"; Flags: shellexec runhidden waituntilterminated; Tasks: firewall; StatusMsg: "Adding the firewall rule..."
Filename: "{app}\{#AppExe}"; Description: "Start {#AppName} now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{cmd}"; Parameters: "/C taskkill /IM {#AppExe} /F"; Flags: runhidden; RunOnceId: "StopApp"
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""{#AppName} phone access"""; Verb: "runas"; Flags: shellexec runhidden waituntilterminated; RunOnceId: "RemoveFirewallRule"; Check: FirewallRuleWasAdded

[UninstallDelete]
Type: dirifempty; Name: "{app}"

[Code]
function FirewallRuleWasAdded: Boolean;
begin
  Result := GetPreviousData('FirewallRule', '') = '1';
end;

procedure RegisterPreviousData(PreviousDataKey: Integer);
var
  Added: string;
begin
  Added := GetPreviousData('FirewallRule', '');
  if WizardIsTaskSelected('firewall') then
    Added := '1';
  SetPreviousData(PreviousDataKey, 'FirewallRule', Added);
end;

[Messages]
FinishedLabel=Setup has installed [name] on your computer.%n%nThe bunny on a screen in the tray switches your displays. The settings window opens on first start so you can check which display is which.
