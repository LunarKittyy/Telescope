; Telescope's Windows setup: a per-user install of the same folder Telescope-windows.zip holds.
; Build: installer/build.ps1 (it passes the defines below), or by hand:
;   iscc /DAppVersion=3.3.1 /DBuild=0 /DSourceDir=..\bundle /DOutputDir=..\out installer\Telescope.iss
; /DRust=1 packs rust/tools/build_windows.ps1's folder and adds the clean-up of what in-app updates bring.
;
; Per-user without admin is the default: the app updates itself by swapping files in its own folder
; (rust/crates/system/src/updates.rs), so the folder has to be writable without admin. {autopf} is %LOCALAPPDATA%\Programs
; then. The first page offers "Install for all users (requires admin)" too, and /ALLUSERS does the same from a command line.
; A copy in a folder it can't write to (an all-users install) updates by running this setup again with one admin prompt,
; which the app starts with /ALLUSERS /DIR=its folder /RELAUNCH=1 (rust/crates/system/src/setup_move.rs).
; Program Files\Telescope belongs to the camera driver, which the app's first-run checklist installs with its own UAC
; prompt, so an all-users install goes to Program Files\Telescope Desktop.

#ifndef AppVersion
  #error Pass /DAppVersion=x.y.z
#endif
#ifndef Build
  #define Build "0"
#endif
#ifndef SourceDir
  #define SourceDir "..\bundle"
#endif
#ifndef OutputDir
  #define OutputDir "..\out"
#endif

#define AppExe "TelescopeDesktop.exe"

[Setup]
; Never change AppId: it's how Windows and the next setup find this install.
AppId={{BF097F77-F8B9-4F70-B23C-0B500DB1A07C}
AppName=Telescope
AppVersion={#AppVersion}
AppVerName=Telescope {#AppVersion}
VersionInfoVersion={#AppVersion}.{#Build}
AppPublisher=LunarKittyy
AppPublisherURL=https://telescope.webcam
AppSupportURL=https://github.com/LunarKittyy/Telescope/issues
AppUpdatesURL=https://github.com/LunarKittyy/Telescope/releases
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
DefaultDirName={code:DefaultDir}
DisableProgramGroupPage=yes
; The folder is the person's choice. NextButtonClick (below) keeps it to a folder of Telescope's own: the uninstaller clears
; what the app adds there by name (lib-*), which in a folder like C:\Android could be theirs
DisableDirPage=no
UsePreviousAppDir=yes
; x64compatible also lets Windows on Arm install it (it runs the x64 app emulated); older Inno only knows x64
#if Ver >= EncodeVer(6, 3, 0)
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#else
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
#endif
MinVersion=10.0
SetupIconFile=..\rust\app\resources\telescope.ico
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName=Telescope
WizardStyle=modern
; CI's pull request check only installs and uninstalls it, so it passes /DFast to skip the slow squeeze
#ifdef Fast
Compression=lzma2/fast
#else
Compression=lzma2/max
#endif
SolidCompression=yes
OutputDir={#OutputDir}
OutputBaseFilename=TelescopeSetup
; Telescope running from this folder gets asked to close (Restart Manager), so its files can be replaced
CloseApplications=yes
RestartApplications=no

; Inno's own words for the install mode dialog, but the all-users option says what it needs. Only English is set here: other
; installer languages keep Inno's text until the next translation pass.
[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Messages]
english.PrivilegesRequiredOverrideAllUsers=Install for &all users (requires admin)

[Tasks]
Name: desktopicon; Description: "Put Telescope on the desktop"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
; The app takes this id too (windows.use_installed_app_id), so its notifications say Telescope, not the exe's name
Name: "{autoprograms}\Telescope"; Filename: "{app}\{#AppExe}"; AppUserModelID: "LunarKittyy.Telescope"
Name: "{autodesktop}\Telescope"; Filename: "{app}\{#AppExe}"; AppUserModelID: "LunarKittyy.Telescope"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "Open Telescope"; Flags: nowait postinstall skipifsilent
; An update the app started as admin (/RELAUNCH=1) has closed it, so setup opens it again. Through Explorer, which starts it as the
; person: setup itself is elevated then, and runasoriginaluser would hand the app that same admin token
Filename: "{win}\explorer.exe"; Parameters: """{app}\{#AppExe}"""; Flags: nowait; Check: RelaunchRequested

#ifdef Rust
[InstallDelete]
; A started trial journal and the old exe left by a migration that crashed would have the next start restore the version before it over this install.
; A build marked failed by a roll-back would otherwise never get its leftovers cleaned up once this setup installs that same build
Type: files; Name: "{app}\.update.json"
Type: files; Name: "{app}\.update-failed"
Type: files; Name: "{app}\.update.json.tmp"
Type: files; Name: "{app}\TelescopeDesktop.old.exe"
#endif

; What the app adds after setup, which the uninstall log can't know about: libraries from in-app updates, the updater's
; working files (rust/crates/system/src/update_guard.rs) and the log shortcut (rust/crates/core/src/diagnostics.rs).
[UninstallDelete]
Type: filesandordirs; Name: "{app}\lib-*"
#ifdef Rust
; An in-app update can bring FFmpeg's next major version and new ui-kit files, which the uninstall log doesn't know
Type: files; Name: "{app}\avcodec-*.dll"
Type: files; Name: "{app}\avformat-*.dll"
Type: files; Name: "{app}\avutil-*.dll"
Type: files; Name: "{app}\swresample-*.dll"
Type: files; Name: "{app}\swscale-*.dll"
Type: files; Name: "{app}\vcruntime140.dll"
Type: files; Name: "{app}\vcruntime140_1.dll"
Type: files; Name: "{app}\msvcp140.dll"
Type: files; Name: "{app}\msvcp140_1.dll"
Type: filesandordirs; Name: "{app}\ui-kit"
#endif
Type: filesandordirs; Name: "{app}\.update-staging"
Type: filesandordirs; Name: "{app}\.previous"
Type: files; Name: "{app}\.update.json"
Type: files; Name: "{app}\.update.json.tmp"
Type: files; Name: "{app}\.update-failed"
Type: files; Name: "{app}\.moved-from"
Type: files; Name: "{app}\.moved-from.tmp"
Type: files; Name: "{app}\TelescopeDesktop.old.exe"
Type: files; Name: "{app}\TelescopeDesktop.failed.exe"
Type: files; Name: "{app}\telescope.log"
; adb as the app downloads it (rust/crates/link/src/adb_download.rs), and a download cut short
Type: filesandordirs; Name: "{localappdata}\Telescope\platform-tools"
Type: filesandordirs; Name: "{localappdata}\Telescope\.adb-*"
; The vision and matting downloads (rust/crates/vision/src/pack.rs), which can be fetched again
Type: filesandordirs; Name: "{localappdata}\Telescope\vision"
Type: filesandordirs; Name: "{localappdata}\Telescope\matting"
; Compiled windows (rust/crates/shell/src/saved.rs)
Type: filesandordirs; Name: "{localappdata}\Telescope\cache"
Type: dirifempty; Name: "{localappdata}\Telescope"
Type: filesandordirs; Name: "{app}\unitycapture"
Type: dirifempty; Name: "{app}"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunValue = 'Telescope';  // rust/crates/system/src/autostart.rs

// The folder the first page starts with: per user it's %LOCALAPPDATA%\Programs\Telescope, for all users Program Files\Telescope Desktop
function DefaultDir(Param: String): String;
begin
  if IsAdminInstallMode then
    Result := ExpandConstant('{autopf}\Telescope Desktop')
  else
    Result := ExpandConstant('{autopf}\Telescope');
end;

function RelaunchRequested(): Boolean;
begin
  Result := ExpandConstant('{param:RELAUNCH|0}') = '1';
end;

// Whether the folder has anything in it
function FolderHasFiles(Dir: String): Boolean;
var
  Found: TFindRec;
begin
  Result := False;
  if FindFirst(Dir + '\*', Found) then
    try
      repeat
        if (Found.Name <> '.') and (Found.Name <> '..') then
        begin
          Result := True;
          Exit;
        end;
      until not FindNext(Found);
    finally
      FindClose(Found);
    end;
end;

// Whether Dir is where the Telescope camera goes
function IsCameraFolder(Dir: String): Boolean;
begin
  Result := (CompareText(Dir, ExpandConstant('{commonpf64}\Telescope')) = 0) or (CompareText(Dir, ExpandConstant('{commonpf32}\Telescope')) = 0);
end;

// The folder page: not the camera's folder, and a folder with other things in it gets a Telescope folder of its own inside it
function NextButtonClick(CurPageID: Integer): Boolean;
var
  Dir: String;
begin
  Result := True;
  // A message box in a silent setup would wait for nobody, and the app's update runs it silently
  if (CurPageID <> wpSelectDir) or WizardSilent() then
    Exit;
  Dir := RemoveBackslash(WizardDirValue);
  if IsCameraFolder(Dir) or (DirExists(Dir) and FolderHasFiles(Dir) and not FileExists(Dir + '\{#AppExe}') and IsCameraFolder(Dir + '\Telescope')) then
  begin
    // Also for Program Files itself, whose Telescope folder it would offer
    MsgBox('Program Files\Telescope is where the Telescope camera goes. Please pick another folder.', mbError, MB_OK);
    Result := False;
  end
  else if DirExists(Dir) and FolderHasFiles(Dir) and not FileExists(Dir + '\{#AppExe}') then
  begin
    if MsgBox('That folder already has other files in it, and Telescope clears its own files from its folder when you uninstall it.' + #13#10#13#10 +
              'Install into ' + Dir + '\Telescope instead?', mbConfirmation, MB_YESNO) = IDYES then
      WizardForm.DirEdit.Text := Dir + '\Telescope'
    else
      Result := False;
  end;
end;

// "Open at sign-in" points the Run key at this copy's exe. Once it's gone that entry would only fail at every
// sign-in, so take it out, but leave one that points at some other copy of Telescope alone.
procedure RemoveStartAtSignIn();
var
  Cmd: String;
begin
  if RegQueryStringValue(HKCU, RunKey, RunValue, Cmd) then
    if Pos(Lowercase(ExpandConstant('{app}\{#AppExe}')), Lowercase(Cmd)) > 0 then
      RegDeleteValue(HKCU, RunKey, RunValue);
end;

function FindWindowEx(Parent, After: HWND; ClassName: String; Title: LongInt): HWND;
  external 'FindWindowExW@user32.dll stdcall uninstallonly';
function GetWindowThreadProcessId(Wnd: HWND; var ProcessId: DWORD): DWORD;
  external 'GetWindowThreadProcessId@user32.dll stdcall uninstallonly';
function SendMessageTimeout(Wnd: HWND; Msg, WParam, LParam, Flags, Timeout: LongInt; var Answer: LongInt): LongInt;
  external 'SendMessageTimeoutW@user32.dll stdcall uninstallonly';

// Tells a running Telescope what Windows tells it at a logout, so it quits properly: On Air says goodbye and the stream ends
procedure AskToQuit(ProcessId: DWORD);
var
  Tray: HWND;
  Owner: DWORD;
  Answer: LongInt;
begin
  Tray := FindWindowEx(0, 0, 'TelescopeTray', 0);
  while Tray <> 0 do
  begin
    if (GetWindowThreadProcessId(Tray, Owner) <> 0) and (Owner = ProcessId) then
    begin
      SendMessageTimeout(Tray, $0016, 1, 1, 2, 5000, Answer);  // WM_ENDSESSION; 2: not when it hangs
      Exit;
    end;
    Tray := FindWindowEx(0, Tray, 'TelescopeTray', 0);
  end;
end;

// The processes running from Exe (a full path), through WMI; Stop ends them. -1 when WMI can't be asked.
function RunningFrom(Exe: String; Stop: Boolean): Integer;
var
  Locator, Wmi, Procs, Proc: Variant;
  I: Integer;
begin
  Result := 0;
  StringChangeEx(Exe, '\', '\\', True);  // WQL string escapes
  StringChangeEx(Exe, '''', '\''', True);
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Wmi := Locator.ConnectServer('.', 'root\CIMV2');
    Procs := Wmi.ExecQuery('SELECT ProcessId FROM Win32_Process WHERE ExecutablePath = ''' + Exe + '''');
    Result := Procs.Count;
    if Stop then
      for I := 0 to Procs.Count - 1 do
      begin
        Proc := Procs.ItemIndex(I);
        AskToQuit(Proc.ProcessId);
        try
          Proc.Terminate(0);
        except
          Log('Already closed: ' + GetExceptionMessage);
        end;
      end;
  except
    Log('Couldn''t look for running processes: ' + GetExceptionMessage);
    Result := -1;
  end;
end;

// Restart Manager only closes apps during setup: close a running Telescope and Get adb's adb server, or files stay
procedure CloseRunningCopies();
var
  App, Adb: String;
  I: Integer;
begin
  App := ExpandConstant('{app}\{#AppExe}');
  Adb := ExpandConstant('{localappdata}\Telescope\platform-tools\adb.exe');
  RunningFrom(App, True);
  RunningFrom(Adb, True);
  for I := 1 to 50 do
  begin
    if (RunningFrom(App, False) <= 0) and (RunningFrom(Adb, False) <= 0) then
      Exit;
    Sleep(100);
  end;
end;

// Text for a PowerShell script, each character as its number: PowerShell takes five characters for a single quote and a folder name can hold them
function PsText(Value: String): String;
var
  I: Integer;
begin
  Result := '';
  for I := 1 to Length(Value) do
  begin
    if I > 1 then
      Result := Result + ',';
    Result := Result + IntToStr(Ord(Value[I]));
  end;
  Result := '(-join [char[]](' + Result + '))';
end;

// A camera an older Telescope (3.1.1 and before) registered from the app's own folder, in the given registry view
function LegacyCameraIn(Root: Integer): Boolean;
var
  Names: TArrayOfString;
  I: Integer;
  Dll, Mine: String;
begin
  Result := False;
  Mine := ExpandConstant('{app}\unitycapture') + '\';
  if not RegGetSubkeyNames(Root, 'SOFTWARE\Classes\CLSID', Names) then
    Exit;
  for I := 0 to GetArrayLength(Names) - 1 do
    if (Pos('{5C2CD55C-92AD-4999-8666-912BD3E7', Uppercase(Names[I])) = 1) and
       RegQueryStringValue(Root, 'SOFTWARE\Classes\CLSID\' + Names[I] + '\InprocServer32', '', Dll) and
       (CompareText(Copy(Dll, 1, Length(Mine)), Mine) = 0) then
    begin
      Result := True;
      Exit;
    end;
end;

// The virtual camera the app installs for every account (rust/crates/outputs/src/wininstall.rs): UnityCapture, or on
// Windows 11 its own (rust/windows/virtualcamera)
function CameraInstalled(): Boolean;
begin
  Result := LegacyCameraIn(HKLM64) or LegacyCameraIn(HKLM32) or
            DirExists(ExpandConstant('{commonpf64}\Telescope\UnityCapture')) or
            DirExists(ExpandConstant('{commonpf64}\Telescope\VirtualCamera')) or
            RegKeyExists(HKLM64, 'SOFTWARE\Classes\CLSID\{5C2CD55C-92AD-4999-8666-912BD3E70010}') or
            RegKeyExists(HKLM64, 'SOFTWARE\Classes\CLSID\{D1063481-2B46-4750-8A9D-85F69573355A}');
end;

// As admin: unregister the cameras and delete Program Files\Telescope (Camera), and this copy's firewall rules
procedure RunAsAdmin(Camera: Boolean);
var
  Script: String;
  ResultCode: Integer;
begin
  Script := '';
  if Camera then
    // Files a camera app still has open go at the next restart, the way setups replace locked files. A Windows 11 camera
    // Windows wouldn't remove (camera access off) keeps its folder so it still works, and the script exits with 21
    Script := '$uc = ' + PsText(ExpandConstant('{commonpf64}\Telescope')) + '; $keep = $null; ' +
      '$rs = Join-Path $env:windir ''Sysnative\regsvr32.exe''; if (-not (Test-Path -LiteralPath $rs)) { $rs = Join-Path $env:windir ''System32\regsvr32.exe'' }; ' +
      'foreach ($n in ''UnityCapture\UnityCaptureFilter64.dll'', ''UnityCapture\UnityCaptureFilter32.dll'', ''VirtualCamera\TelescopeCamera.dll'') { ' +
      '$d = Join-Path $uc $n; if (Test-Path -LiteralPath $d) { ' +
      '$r = Start-Process $rs -ArgumentList ''/s'', ''/u'', ([char]34 + $d + [char]34) -Wait -PassThru; ' +
      'if ($r.ExitCode -and $n -like ''VirtualCamera\*'') { $keep = Split-Path $d } } }; ' +
      '$gone = if ($keep) { @(Get-ChildItem -LiteralPath $uc -Force | Where-Object { $_.FullName -ne $keep }) } else { @(Get-Item -LiteralPath $uc) }; ' +
      // Windows' camera service lets go of the camera about 20 seconds after it was last used
      'for ($n = 0; $n -lt 80; $n++) { ' +
      'foreach ($g in $gone) { Remove-Item -LiteralPath $g.FullName -Recurse -Force -ErrorAction SilentlyContinue }; ' +
      'if (-not @($gone | Where-Object { Test-Path -LiteralPath $_.FullName }).Count) { break }; Start-Sleep -Milliseconds 500 }; ' +
      '$left = @(foreach ($g in $gone) { if (Test-Path -LiteralPath $g.FullName) { ' +
      '@(Get-ChildItem -LiteralPath $g.FullName -Recurse -Force | Sort-Object { $_.FullName.Length } -Descending) + @(Get-Item -LiteralPath $g.FullName) } }); ' +
      'if ($left) { ' +
      '$k = ''HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager''; $p = @(); ' +
      // The list is in pairs: another program's that ended halfway is made whole, so ours don't become its other half
      '$old = (Get-ItemProperty -LiteralPath $k -ErrorAction SilentlyContinue).PendingFileRenameOperations; if ($old) { $p += $old; if ($p.Count % 2) { $p += '''' } }; ' +
      'foreach ($i in $left) { $p += ''\??\'' + $i.FullName; $p += '''' }; ' +
      'Set-ItemProperty -LiteralPath $k -Name PendingFileRenameOperations -Type MultiString -Value ([string[]]$p) }; ';
  if Camera then
    // A camera an older Telescope (3.1.1 and before) registered from the app's own folder, which the user can write to: that DLL
    // is never run as admin, so its registration goes by key in both views (a 32-bit PowerShell sees only one by path)
    Script := Script + '$mine = ' + PsText(ExpandConstant('{app}\unitycapture') + '\') + '; ' +
      'foreach ($v in ''Registry64'', ''Registry32'') { ' +
      '$hk = [Microsoft.Win32.RegistryKey]::OpenBaseKey(''LocalMachine'', $v); ' +
      '$cl = $hk.OpenSubKey(''SOFTWARE\Classes\CLSID'', $true); if (-not $cl) { continue }; ' +
      '$in = $hk.OpenSubKey(''SOFTWARE\Classes\CLSID\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance'', $true); ' +
      'foreach ($n in @($cl.GetSubKeyNames() | Where-Object { $_ -like ''{5C2CD55C-92AD-4999-8666-912BD3E7*'' })) { ' +
      '$s = $cl.OpenSubKey($n + ''\InprocServer32''); $d = if ($s) { $s.GetValue('''') } else { $null }; ' +
      'if ($d -and ([string]$d).StartsWith($mine, [StringComparison]::OrdinalIgnoreCase)) { ' +
      'if ($in) { $in.DeleteSubKeyTree($n, $false) }; $cl.DeleteSubKeyTree($n, $false) } } }; ';
  Script := Script +
    '$ours = @('+ PsText(ExpandConstant('{app}\{#AppExe}')) + ', ' +
    PsText(ExpandConstant('{localappdata}\Telescope\platform-tools\adb.exe')) + '); ' +
    'Get-NetFirewallApplicationFilter | Where-Object { $ours -contains $_.Program } | Get-NetFirewallRule | ' +
    'Remove-NetFirewallRule';
  if Camera then
    Script := Script + '; if ($keep) { exit 21 }';
  // Not {sysnative}: UAC can't find that path. This PowerShell is 32-bit like the uninstaller, hence {commonpf64} and Sysnative regsvr32
  repeat
    if ShellExec('runas', ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
                 '-NoProfile -NonInteractive -Command "' + Script + '"', '', SW_HIDE, ewWaitUntilTerminated,
                 ResultCode) then
    begin
      if not Camera or (ResultCode <> 21) then
        Exit;
      Log('Windows didn''t remove the Windows 11 camera');
      if UninstallSilent() or
         (MsgBox('Windows didn''t remove the Telescope camera. That happens when camera access is off in Settings > Privacy & security > Camera.' + #13#10#13#10 +
                 'Turn it on and try again, or remove the camera later by installing Telescope again and uninstalling it.',
                 mbError, MB_RETRYCANCEL) <> IDRETRY) then
        Exit;
    end
    else
    begin
      Log('The admin clean-up didn''t run: ' + SysErrorMessage(ResultCode));
      if not Camera or UninstallSilent() or
         (MsgBox('The Telescope camera is still installed because Windows didn''t get admin permission to remove it.' + #13#10#13#10 +
                 'You can try again, or remove it later by installing Telescope again and uninstalling it.',
                 mbError, MB_RETRYCANCEL) <> IDRETRY) then
        Exit;
    end;
  until False;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Settings, Adb: String;
  Camera: Boolean;
begin
  if CurUninstallStep = usUninstall then
  begin
    CloseRunningCopies();  // after "Are you sure?", so saying no there leaves Telescope running
    RemoveStartAtSignIn();
    Camera := False;
    if CameraInstalled() then
      // Silent only as admin already: an admin prompt out of nowhere would be worse than leaving it
      if UninstallSilent() then
        Camera := IsAdmin()
      else if IsAdmin() then
        Camera := MsgBox('Also remove the Telescope virtual camera?' + #13#10#13#10 +
                         'It''s installed for everyone on this computer.',
                         mbConfirmation, MB_YESNO) = IDYES
      else
        Camera := MsgBox('Also remove the Telescope virtual camera?' + #13#10#13#10 +
                         'It''s installed for everyone on this computer which is why Windows will ask for admin permission.',
                         mbConfirmation, MB_YESNO) = IDYES;
    // Firewall rules need admin too: removed along with the camera, or anyway when that needs no prompt
    if Camera or IsAdmin() then
      RunAsAdmin(Camera);
  end;
  if CurUninstallStep = usPostUninstall then
  begin
    DelTree(GetEnv('TEMP') + '\Telescope', True, True, True);  // the log (rust/crates/core/src/diagnostics.rs)
    // adb still locked (a server that outlived Telescope): delete it at the next sign-in, which needs no admin
    Adb := ExpandConstant('{localappdata}\Telescope');
    if DirExists(Adb + '\platform-tools') then
      RegWriteStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\RunOnce', 'TelescopeCleanup',
                          'cmd.exe /d /c "rd /s /q "' + Adb + '\platform-tools" & rd "' + Adb + '""');
    // Settings and pairings stay unless asked, so a reinstall picks up where it left off
    Settings := ExpandConstant('{userappdata}\Telescope');
    if DirExists(Settings) and not UninstallSilent() then
      if MsgBox('Also delete your Telescope settings and paired phones?' + #13#10#13#10 +
                'Keep them if you might install Telescope again.',
                mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(Settings, True, True, True);
  end;
end;
