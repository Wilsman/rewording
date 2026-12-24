; Per-user Windows installer for Rewording, built the way Hex builds its own
; (packaging/windows/hex.iss): no admin rights, no pages but the last, and the
; app keeps updating itself afterwards. It installs
;
;   %LOCALAPPDATA%\Programs\Rewording\rewording.exe
;   %LOCALAPPDATA%\Programs\Rewording\rewording.ico   (for the shortcut)
;   %LOCALAPPDATA%\Programs\Rewording\uninstall\      (the uninstaller)
;   Start Menu\Programs\Rewording.lnk
;
; The in-app updater replaces rewording.exe in place, so the shortcut and a
; Launch at login entry keep working, and it keeps the Apps & Features
; version current (src/updater.rs, UNINSTALL_KEY). Settings and the
; downloaded model stay on uninstall unless the user asks to remove them.
;
; Compile with scripts/release.ps1, which passes:
;   /DAppVersion=0.3.1 /DExecutable=<rewording.exe> /DOutputDir=<dir>

#ifndef AppVersion
  #error Pass /DAppVersion=<version>
#endif
#ifndef Executable
  #error Pass /DExecutable=<path to rewording.exe>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

[Setup]
; Keep this AppId forever: it names the Apps & Features entry, and
; src/updater.rs updates that entry's version after a self-update.
AppId={{B6FA34A7-4D0D-4558-B64C-40AD36FF3CCA}
AppName=Rewording
AppVersion={#AppVersion}
AppVerName=Rewording {#AppVersion}
AppPublisher=Rewording
AppPublisherURL=https://github.com/Wilsman/rewording
AppSupportURL=https://github.com/Wilsman/rewording/issues
AppUpdatesURL=https://github.com/Wilsman/rewording/releases
PrivilegesRequired=lowest
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
DefaultDirName={localappdata}\Programs\Rewording
DisableDirPage=yes
UsePreviousAppDir=no
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableWelcomePage=yes
UninstallFilesDir={app}\uninstall
UninstallDisplayName=Rewording
UninstallDisplayIcon={app}\rewording.ico
SetupIconFile=..\assets\icon.ico
WizardStyle=modern
Compression=lzma2/max
; Compress in blocks on four threads: half the time for a 0.5% larger installer.
LZMAUseSeparateProcess=yes
LZMANumBlockThreads=4
LZMABlockSize=20480
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=rewording-setup-x64
; Running copies are stopped in PrepareToInstall instead: Rewording lives in
; the tray, which the Restart Manager can't close for it.
CloseApplications=no
RestartApplications=no
MinVersion=10.0

[Files]
Source: "{#Executable}"; DestDir: "{app}"; DestName: "rewording.exe"; Flags: ignoreversion
Source: "..\assets\icon.ico"; DestDir: "{app}"; DestName: "rewording.ico"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Rewording"; Filename: "{app}\rewording.exe"; IconFilename: "{app}\rewording.ico"; Comment: "Highlight text, press one key: reword it or get a quick explanation"

[Run]
Filename: "{app}\rewording.exe"; Description: "Open Rewording"; Flags: postinstall nowait skipifsilent

[UninstallDelete]
; What a self-update leaves behind until the next launch.
Type: files; Name: "{app}\rewording.exe.old"
Type: dirifempty; Name: "{app}"

[Code]
const
  RUN_KEY = 'Software\Microsoft\Windows\CurrentVersion\Run';

{ Stops a Rewording running from this install: it holds rewording.exe and
  the single-instance lock. A copy running from anywhere else is left alone.
  The exe can stay locked for a moment after its process ends (the graphics
  driver or an antivirus scan), so this waits, up to 30 s, until it's free. }
procedure StopInstalledRewording();
var
  ResultCode: Integer;
  App: String;
begin
  App := ExpandConstant('{app}\');
  StringChangeEx(App, '''', '''''', True);
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -WindowStyle Hidden -Command "Get-Process rewording -ErrorAction SilentlyContinue | ' +
    'Where-Object { $_.Path -and $_.Path.StartsWith(''' + App + ''', [StringComparison]::OrdinalIgnoreCase) } | ' +
    'Stop-Process -Force -ErrorAction SilentlyContinue; ' +
    '$exe = ''' + App + 'rewording.exe''; ' +
    'for ($i = 0; $i -lt 120 -and (Test-Path -LiteralPath $exe); $i++) { ' +
    'try { [IO.File]::Open($exe, ''Open'', ''ReadWrite'', ''None'').Close(); break } catch { Start-Sleep -Milliseconds 250 } }"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopInstalledRewording();
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep = usUninstall then
  begin
    StopInstalledRewording();
    { Launch at login, when it starts this install. }
    if RegQueryStringValue(HKCU, RUN_KEY, 'Rewording', Command) and
       (Pos(LowerCase(ExpandConstant('{app}\')), LowerCase(Command)) > 0) then
      RegDeleteValue(HKCU, RUN_KEY, 'Rewording');
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    if not UninstallSilent and
       (MsgBox('Also delete Rewording''s settings and its downloaded on-device model (about 3 GB)?' + #13#10#13#10 +
               'Keep them if you might install Rewording again.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES) then
    begin
      DelTree(ExpandConstant('{userappdata}\Rewording'), True, True, True);
      DelTree(ExpandConstant('{localappdata}\Rewording'), True, True, True);
    end;
  end;
end;
