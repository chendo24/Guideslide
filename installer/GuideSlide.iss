; GuideSlide Windows Installer & Clean Uninstaller (Inno Setup 6)
; - Installs cleanly into a single user-selectable folder (default: %LOCALAPPDATA%\Programs\GuideSlide)
; - Registers in Windows Instellingen -> Apps for 1-click uninstall
; - Automatically removes ALL leftover data on uninstall (AI models, WebView2 cache, brand templates, settings)
; - Gives the user an explicit, crystal-clear Dutch choice to KEEP or DELETE their saved manuals

#ifndef MyAppVersion
  #define MyAppVersion "0.5.13"
#endif

#ifndef AppExePath
  #define AppExePath "..\Guideslide.exe"
#endif

#define MyAppName "GuideSlide"
#define MyAppPublisher "GuideSlide"
#define MyAppURL "https://github.com/chendo24/Guideslide-releases"
#define MyAppExeName "Guideslide.exe"

[Setup]
; Stable GUID so future GuideSlide versions upgrade cleanly in-place
AppId={{7B6F5C4E-8A2D-4C19-9F42-5E1B3A7C9D08}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/releases
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DisableDirPage=no
DisableWelcomePage=no
DisableProgramGroupPage=yes
; Per-user install by default (zero admin UAC prompt needed, works on every laptop);
; IT admins can still pass /ALLUSERS on the command line for Program Files.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=..\assets\guideslide.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
UninstallDisplayName={#MyAppName}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close running GuideSlide gracefully during upgrade or uninstall so WebView2 never locks files
CloseApplications=force
CloseApplicationsFilter={#MyAppExeName}
OutputDir=..\target\installer
OutputBaseFilename=GuideSlide-Setup-{#MyAppVersion}
VersionInfoVersion={#MyAppVersion}.0
VersionInfoProductName={#MyAppName}
VersionInfoDescription={#MyAppName} Installatieprogramma
ChangesAssociations=yes

[Languages]
Name: "nl"; MessagesFile: "compiler:Languages\Dutch.isl"

[Messages]
nl.ConfirmUninstall=Weet je zeker dat je %1 volledig wilt verwijderen?%n%nAlle gedownloade AI-taalmodellen (LLM's), instellingen, updates, cache en opgeslagen sjablonen worden ook direct verwijderd. Daarna kun je zelf kiezen of je je gemaakte handleidingen wilt bewaren of verwijderen.

[Tasks]
Name: "desktopicon"; Description: "Snelkoppeling op het bureaublad plaatsen"; GroupDescription: "Snelkoppelingen:"; Flags: checkedonce

[Files]
Source: "{#AppExePath}"; DestDir: "{app}"; DestName: "{#MyAppExeName}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Comment: "Maak stap-voor-stap handleidingen (100% lokaal)"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon; Comment: "Maak stap-voor-stap handleidingen (100% lokaal)"

[Registry]
; Per-user Windows file associations for GuideSlide's two native portable formats (.guideslide & .gsconfig)
Root: HKCU; Subkey: "Software\Classes\.guideslide"; ValueType: string; ValueName: ""; ValueData: "GuideSlide.Manual"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\GuideSlide.Manual"; ValueType: string; ValueName: ""; ValueData: "GuideSlide Handleiding"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\GuideSlide.Manual\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"
Root: HKCU; Subkey: "Software\Classes\GuideSlide.Manual\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""

Root: HKCU; Subkey: "Software\Classes\.gsconfig"; ValueType: string; ValueName: ""; ValueData: "GuideSlide.Settings"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\GuideSlide.Settings"; ValueType: string; ValueName: ""; ValueData: "GuideSlide Instellingen"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\GuideSlide.Settings\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#MyAppExeName},0"
Root: HKCU; Subkey: "Software\Classes\GuideSlide.Settings\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{#MyAppName} direct starten"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#MyAppExeName}"; Flags: nowait runasoriginaluser; Check: IsOtaUpdate

[UninstallDelete]
; Clean up any stray portable WebView2, local-ai or update folders inside the install directory
Type: filesandordirs; Name: "{app}\Guideslide.exe.WebView2"
Type: filesandordirs; Name: "{app}\local-ai"
Type: filesandordirs; Name: "{app}\updates"

[Code]
const
  WM_CLOSE = $0010;

procedure CloseRunningGuideSlide;
var
  Wnd: HWND;
  Attempt, ResultCode: Integer;
begin
  if not CheckForMutexes('GuideSlideAppRunningMutex') then
    Exit;

  // Ask GuideSlide to save and exit gracefully first
  Wnd := FindWindowByWindowName('GuideSlide — Handleiding Studio');
  if Wnd <> 0 then
    PostMessage(Wnd, WM_CLOSE, 0, 0);

  for Attempt := 1 to 15 do
  begin
    if not CheckForMutexes('GuideSlideAppRunningMutex') then
      Exit;
    Sleep(200);
  end;

  // Fallback if the window was minimized/frameless or unresponsive
  if CheckForMutexes('GuideSlideAppRunningMutex') then
  begin
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/IM Guideslide.exe /F', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    Sleep(400);
  end;
end;

function InitializeSetup(): Boolean;
begin
  CloseRunningGuideSlide;
  Result := True;
end;

function InitializeUninstall(): Boolean;
begin
  CloseRunningGuideSlide;
  Result := True;
end;

function HasCommandSwitch(const SwitchName: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), SwitchName) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function IsOtaUpdate(): Boolean;
begin
  Result := HasCommandSwitch('/OTAUPDATE');
end;

function IsDirCompletelyEmpty(const DirPath: String): Boolean;
var
  FindRec: TFindRec;
begin
  Result := True;
  if not DirExists(DirPath) then
    Exit;
  if FindFirst(AddBackslash(DirPath) + '*', FindRec) then
  begin
    try
      repeat
        if (FindRec.Name <> '.') and (FindRec.Name <> '..') then
        begin
          Result := False;
          Exit;
        end;
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;
end;

function CountSavedManuals(const RootDir: String): Integer;
var
  FindRec: TFindRec;
  SubPath: String;
begin
  Result := 0;
  if not DirExists(RootDir) then
    Exit;
  if FindFirst(AddBackslash(RootDir) + '*', FindRec) then
  begin
    try
      repeat
        if ((FindRec.Attributes and FILE_ATTRIBUTE_DIRECTORY) <> 0) and
           (FindRec.Name <> '.') and (FindRec.Name <> '..') then
        begin
          SubPath := AddBackslash(RootDir) + FindRec.Name;
          if FileExists(AddBackslash(SubPath) + 'project.json') then
            Result := Result + 1;
        end;
      until not FindNext(FindRec);
    finally
      FindClose(FindRec);
    end;
  end;
end;

function DeleteDirWithRetry(const DirPath: String): Boolean;
var
  Attempt: Integer;
begin
  Result := True;
  if not DirExists(DirPath) then
    Exit;
  for Attempt := 1 to 14 do
  begin
    if DelTree(DirPath, True, True, True) then
    begin
      Result := True;
      Exit;
    end;
    Sleep(300);
  end;
  Result := not DirExists(DirPath);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  LocalDataDir, LocalAiDir, LocalModelsDir, LocalUpdatesDir, LocalBrandDir: String;
  RoamingDataDir, TempRoot, TempWvDir, TempUpdDir, ManualsDir: String;
  ManualCount: Integer;
  CountLine, BodyText: String;
  ButtonLabels: TArrayOfString;
  Choice: Integer;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    // 1. Always remove ALL downloaded LLMs (AI models) and leftover GuideSlide app data cleanly:
    //    - Explicitly delete local-ai\models (*.gguf / *.part) FIRST so multi-GB LLMs are ALWAYS wiped
    //      even if WebView2 takes a moment to release its lockfile!
    //    - Then delete updates, brand templates, WebView2 cache, %LOCALAPPDATA%\Guideslide,
    //      %APPDATA%\Guideslide, and any %TEMP%\Guideslide-* fallback directories.
    LocalDataDir := ExpandConstant('{localappdata}\Guideslide');
    LocalAiDir := AddBackslash(LocalDataDir) + 'Guideslide\data\local-ai';
    LocalModelsDir := AddBackslash(LocalAiDir) + 'models';
    LocalUpdatesDir := AddBackslash(LocalDataDir) + 'Guideslide\data\updates';
    LocalBrandDir := AddBackslash(LocalDataDir) + 'Guideslide\data\brand';
    RoamingDataDir := ExpandConstant('{userappdata}\Guideslide');

    DeleteDirWithRetry(LocalModelsDir);
    DeleteDirWithRetry(LocalAiDir);
    DeleteDirWithRetry(LocalUpdatesDir);
    DeleteDirWithRetry(LocalBrandDir);
    DeleteDirWithRetry(LocalDataDir);
    DeleteDirWithRetry(RoamingDataDir);

    TempRoot := GetEnv('TEMP');
    if TempRoot <> '' then
    begin
      TempWvDir := AddBackslash(TempRoot) + 'Guideslide-WebView2';
      DeleteDirWithRetry(TempWvDir);
      TempUpdDir := AddBackslash(TempRoot) + 'Guideslide-Updates';
      DeleteDirWithRetry(TempUpdDir);
    end;

    // Remove the install folder if completely empty
    if DirExists(ExpandConstant('{app}')) then
      RemoveDir(ExpandConstant('{app}'));

    // 2. Ask the user whether to KEEP or DELETE saved manuals in Documents\Guideslide-Projecten
    ManualsDir := ExpandConstant('{userdocs}\Guideslide-Projecten');
    if DirExists(ManualsDir) then
    begin
      if IsDirCompletelyEmpty(ManualsDir) then
      begin
        // Empty folder with zero files inside -> clean up quietly
        DeleteDirWithRetry(ManualsDir);
      end
      else if HasCommandSwitch('/PURGEMANUALS') then
      begin
        DeleteDirWithRetry(ManualsDir);
      end
      else
      begin
        ManualCount := CountSavedManuals(ManualsDir);
        if ManualCount = 1 then
          CountLine := 'In je map Documenten staat nog 1 opgeslagen handleiding:'
        else if ManualCount > 1 then
          CountLine := 'In je map Documenten staan nog ' + IntToStr(ManualCount) + ' opgeslagen handleidingen:'
        else
          CountLine := 'In je map Documenten staan nog bestanden in je handleidingenmap:';

        BodyText :=
          'GuideSlide, alle gedownloade AI-taalmodellen (LLM''s), instellingen, updates, cache en sjablonen zijn volledig verwijderd.' + #13#10 + #13#10 +
          CountLine + #13#10 +
          ManualsDir;

        SetArrayLength(ButtonLabels, 2);
        ButtonLabels[0] :=
          'Handleidingen &bewaren (aanbevolen)' + #13#10 +
          'Je gemaakte handleidingen blijven veilig staan in je map Documenten.';
        ButtonLabels[1] :=
          'Ook alle handleidingen &verwijderen' + #13#10 +
          'Verwijdert de volledige map Guideslide-Projecten definitief van deze computer.';

        Choice := SuppressibleTaskDialogMsgBox(
          'Wil je je gemaakte handleidingen bewaren of ook verwijderen?',
          BodyText,
          mbConfirmation,
          MB_YESNO,
          ButtonLabels,
          0,
          IDYES
        );

        if Choice = IDNO then
          DeleteDirWithRetry(ManualsDir);
      end;
    end;
  end;
end;
