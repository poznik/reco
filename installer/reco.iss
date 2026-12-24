; Установщик Reco для Windows, Inno Setup 6. Собирает его tools/release.py.
;
; - Ставится для себя, без прав администратора, в папку Reco\bin пользователя. Путь между версиями
;   не меняется: по нему записан автозапуск.
; - Встречи, настройки, журнал и модели лежат рядом, в папке Reco. Ни обновление, ни удаление их
;   не трогают.
; - Обновление — тот же установщик поверх. Работающий Reco он просит выйти и потом запускает снова.
;   Пока идёт запись, Reco отказывается, и установка не начинается.
; - Автообновление (crates/reco/src/update.rs) запускает установщик тихо. Код выхода 7 для него
;   значит «идёт запись».
; - Файлы прежней версии, которых нет в новой, уходят по её списку reco.files.
; - AppGuid не менять никогда: по нему новая версия находит установленную.
;
; Home и AppGuid задают только проверки (tools/check_install.py): своя папка и своё имя.

#ifndef AppVersion
  #error Нужна версия: /DAppVersion=0.1.0
#endif
#ifndef Payload
  #error Нужна папка с файлами программы: /DPayload=<папка с reco.exe>
#endif
#ifndef Output
  #define Output "."
#endif
#ifndef AppCommit
  #define AppCommit "?"
#endif

#ifdef Home
  #define AppName "Reco (проверка " + Copy(AppGuid, 1, 8) + ")"
  #define HomeKey " --home """ + Home + """"
  #define AutostartName "Reco " + Home
#else
  #define AppGuid "B7C3F0A4-1D52-4E0B-8C56-93A7E1D4F6B2"
  #define AppName "Reco"
  #define Home "{%USERPROFILE}\Reco"
  #define HomeKey ""
  #define AutostartName "Reco"
#endif
#define Run "Software\Microsoft\Windows\CurrentVersion\Run"

[Setup]
AppId={{{#AppGuid}}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Reco
AppComments=Сборка {#AppCommit}
VersionInfoVersion={#AppVersion}
VersionInfoProductName=Reco
VersionInfoDescription=Установка Reco
DefaultDirName={#Home}\bin
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Минимум окна, Reco.App.csproj.
MinVersion=10.0.19041
WizardStyle=modern
SetupIconFile=..\ui\windows\Reco.App\Assets\reco.ico
UninstallDisplayIcon={app}\reco.exe
UninstallDisplayName={#AppName}
SetupMutex=RecoSetup{#AppGuid}
; Reco и окно закрываются своей просьбой в PrepareToInstall. Это запасной путь, если она не помогла.
CloseApplications=force
RestartApplications=no
SetupLogging=yes
ShowLanguageDialog=no
OutputDir={#Output}
OutputBaseFilename=Reco-{#AppVersion}-setup
#ifdef Fast
Compression=lzma2/fast
#else
Compression=lzma2/ultra64
LZMAUseSeparateProcess=yes
#endif
SolidCompression=yes

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[Messages]
UninstalledAll=Reco удалён. Встречи, настройки и модели остались в папке Reco: новая установка возьмёт их оттуда.

[CustomMessages]
ReadyInstall=Будет установлен Reco %1.
ReadyUpdate=Reco будет обновлён: %1 → %2.
ReadyKeeps=Встречи, настройки и модели останутся на месте.
ReadyRestart=Если Reco запущен, он закроется на время установки и запустится снова.
Downgrade=Установлен Reco %1, он новее, чем %2 в этом установщике.%n%nПоставить %2 вместо него?
Recording=Сейчас идёт запись созвона. Установка возможна, когда она закончится.
Autostart=Запускать вместе с Windows, чтобы созвоны записывались сами

[Tasks]
Name: "autostart"; Description: "{cm:Autostart}"

[Files]
Source: "{#Payload}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\reco.exe"; Parameters: "--main{#StringChange(HomeKey, '"', '""')}"; Comment: "Записи созвонов"

[Registry]
; Только при первой установке: выключенный в настройках автозапуск обновление не возвращает.
Root: HKCU; Subkey: "{#Run}"; ValueType: string; ValueName: "{#AutostartName}"; ValueData: """{app}\reco.exe""{#StringChange(HomeKey, '"', '""')}"; Tasks: autostart; Check: not IsUpdate

[Run]
; Работавший до обновления Reco запускает сам установщик (StartAgain).
Filename: "{app}\reco.exe"; Parameters: "--hello{#StringChange(HomeKey, '"', '""')}"; Description: "{cm:LaunchProgram,Reco}"; Flags: nowait postinstall skipifsilent; Check: not RecoWasRunning

[Code]
const
  // Ответы reco.exe --send, main.rs.
  Closed = 0;
  Busy = 3;
  NotRunning = 4;
  Quit = 'закрыться-если-свободен';

var
  // Версия, которая стоит сейчас. Пусто — первая установка.
  InstalledVersion: String;
  WasRunning: Boolean;
  Restarted: Boolean;
  OldFiles: TStringList;

function IsUpdate: Boolean;
begin
  Result := InstalledVersion <> '';
end;

function RecoWasRunning: Boolean;
begin
  Result := WasRunning;
end;

function HomeKey: String;
begin
  Result := '{#HomeKey}';
end;

function InitializeSetup: Boolean;
var
  Installed, Offered: Int64;
begin
  Result := True;
  OldFiles := TStringList.Create;
  if not RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{' + '{#AppGuid}' + '}_is1',
    'DisplayVersion', InstalledVersion) then
    InstalledVersion := '';
  Log('Установлена версия: ' + InstalledVersion);
  if IsUpdate and StrToVersion(InstalledVersion, Installed) and StrToVersion('{#AppVersion}', Offered)
    and (ComparePackedVersion(Installed, Offered) > 0) then
    Result := SuppressibleMsgBox(FmtMessage(CustomMessage('Downgrade'), [InstalledVersion, '{#AppVersion}']),
      mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (PageID = wpSelectTasks) and IsUpdate;
end;

function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo, MemoTypeInfo,
  MemoComponentsInfo, MemoGroupInfo, MemoTasksInfo: String): String;
begin
  if IsUpdate then
    Result := FmtMessage(CustomMessage('ReadyUpdate'), [InstalledVersion, '{#AppVersion}'])
      + NewLine + NewLine + CustomMessage('ReadyKeeps') + NewLine + CustomMessage('ReadyRestart')
  else
    Result := FmtMessage(CustomMessage('ReadyInstall'), ['{#AppVersion}']);
  if MemoTasksInfo <> '' then
    Result := Result + NewLine + NewLine + MemoTasksInfo;
end;

// Просит Reco этой папки выйти и ждёт, пока он выйдет.
function AskToQuit: Integer;
var
  Reco: String;
  Again, I: Integer;
begin
  Result := NotRunning;
  Reco := ExpandConstant('{app}\reco.exe');
  if not FileExists(Reco) then
    Exit;
  if not Exec(Reco, '--send "' + Quit + '"' + HomeKey, '', SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := NotRunning;
  Log(Format('Просьба выйти: ответ %d', [Result]));
  if Result <> Closed then
    Exit;
  for I := 1 to 75 do
  begin
    Again := NotRunning;
    if not Exec(Reco, '--send "нет такого пункта"' + HomeKey, '', SW_HIDE, ewWaitUntilTerminated, Again)
      or (Again = NotRunning) then
      Break;
    Sleep(200);
  end;
  // значка уже нет, а процесс ещё закрывает файлы
  Sleep(500);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Answer: Integer;
begin
  Result := '';
  Answer := AskToQuit;
  WasRunning := Answer = Closed;
  if Answer = Busy then
    Result := CustomMessage('Recording');
end;

function SafeName(const Name: String): Boolean;
begin
  Result := (Name <> '') and (Pos('..', Name) = 0) and (Pos(':', Name) = 0)
    and (Copy(Name, 1, 1) <> '\') and (Copy(Name, 1, 1) <> '/');
end;

procedure LoadList(List: TStringList);
var
  Lines: TArrayOfString;
  I: Integer;
begin
  List.Clear;
  if LoadStringsFromFile(ExpandConstant('{app}\reco.files'), Lines) then
    for I := 0 to GetArrayLength(Lines) - 1 do
      if SafeName(Trim(Lines[I])) then
        List.Add(Trim(Lines[I]));
end;

// Удаляет файлы прежней версии, которых нет в новой, и опустевшие после них папки.
procedure RemoveStaleFiles;
var
  Fresh: TStringList;
  Root, Dir: String;
  I: Integer;
begin
  Fresh := TStringList.Create;
  try
    LoadList(Fresh);
    Root := ExpandConstant('{app}');
    for I := 0 to OldFiles.Count - 1 do
      if (Fresh.Count > 0) and (Fresh.IndexOf(OldFiles[I]) < 0) and FileExists(Root + '\' + OldFiles[I]) then
      begin
        Log('Лишний файл прежней версии: ' + OldFiles[I]);
        DeleteFile(Root + '\' + OldFiles[I]);
        Dir := ExtractFileDir(Root + '\' + OldFiles[I]);
        while (Length(Dir) > Length(Root)) and RemoveDir(Dir) do
          Dir := ExtractFileDir(Dir);
      end;
  finally
    Fresh.Free;
  end;
end;

procedure StartAgain;
var
  Code: Integer;
begin
  if WasRunning and not Restarted then
  begin
    Restarted := True;
    Exec(ExpandConstant('{app}\reco.exe'), Trim(HomeKey), '', SW_SHOWNORMAL, ewNoWait, Code);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssInstall then
    LoadList(OldFiles)
  else if CurStep = ssPostInstall then
    RemoveStaleFiles
  else if CurStep = ssDone then
    StartAgain;
end;

procedure DeinitializeSetup;
begin
  // Установка сорвалась после выхода Reco: без него созвоны не записываются.
  if WasRunning and not Restarted then
  begin
    Log('Установка не дошла до конца, запускаю Reco снова');
    StartAgain;
  end;
  if OldFiles <> nil then
    OldFiles.Free;
end;

function InitializeUninstall: Boolean;
begin
  Result := AskToQuit <> Busy;
  if not Result then
    SuppressibleMsgBox(CustomMessage('Recording'), mbInformation, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  // Автозапуск мог включить и сам Reco. Чужую копию с тем же именем не трогаем.
  if RegQueryStringValue(HKCU, '{#Run}', '{#AutostartName}', Command)
    and (Pos(Lowercase(ExpandConstant('{app}\reco.exe')), Lowercase(Command)) > 0) then
  begin
    RegDeleteValue(HKCU, '{#Run}', '{#AutostartName}');
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', '{#AutostartName}');
  end;
  // Скачанные обновления и копия прежней версии.
  DelTree(ExpandConstant('{#Home}\updates'), True, True, True);
end;
