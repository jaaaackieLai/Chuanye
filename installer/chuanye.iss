; 川頁安裝檔。由 build.py installer 編譯。
#ifndef CyVer
  #error 請用 python build.py installer 編譯（版本號在 VERSION）
#endif
[Setup]
AppId={{A4C1D9E2-57B0-4E0B-9C55-1F0D3B7A6E28}
AppName=川頁
AppVersion={#CyVer}
AppPublisher=Chuanye
DefaultDirName={autopf}\Chuanye
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir=..\dist
OutputBaseFilename=Chuanye-Setup-{#CyVer}
SetupIconFile=..\build\chuanye.ico
UninstallDisplayIcon={app}\{#CyVer}\ChuanyeSettings.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; 輸入法 DLL 會被所有程式載入；不要要求使用者關閉所有程式
CloseApplications=no
RestartApplications=no

[Languages]
Name: "zhtw"; MessagesFile: "compiler:Languages\ChineseTraditional.isl"

[Tasks]
Name: "setdefault"; Description: "把川頁設為預設輸入法（微軟注音仍會保留）"; Flags: unchecked
Name: "voice"; Description: "下載語音聽寫的模型（約 546 MB）"

[Files]
; 各版本放在自己的資料夾，升級時不必覆寫使用中的 DLL。舊版本在安裝結束時清掉，見 [Code]
; 檔名帶內容雜湊：同名就是同內容，已存在時不必再寫一份
Source: "..\build\model.bin"; DestDir: "{app}"; DestName: "{#CyModel}"; Flags: onlyifdoesntexist uninsrestartdelete
Source: "..\build\english.bin"; DestDir: "{app}"; DestName: "{#CyEnglish}"; Flags: onlyifdoesntexist uninsrestartdelete
Source: "..\build\rerank.bin"; DestDir: "{app}"; DestName: "{#CyRerank}"; Flags: onlyifdoesntexist uninsrestartdelete
Source: "..\build\ChuanyeSettings.exe"; DestDir: "{app}\{#CyVer}"; Flags: ignoreversion restartreplace uninsrestartdelete
Source: "..\build\ChuanyeVoice.exe"; DestDir: "{app}\{#CyVer}"; Flags: ignoreversion restartreplace uninsrestartdelete
Source: "..\build\Chuanye32.dll"; DestDir: "{app}\{#CyVer}"; Flags: ignoreversion 32bit regserver restartreplace uninsrestartdelete
Source: "..\build\Chuanye64.dll"; DestDir: "{app}\{#CyVer}"; Flags: ignoreversion 64bit regserver restartreplace uninsrestartdelete
; 只在舊版 DLL 還在使用時才放進舊資料夾，見 [Code] 的 ForwardSettings
Source: "..\build\ChuanyeForward.exe"; Flags: dontcopy
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\MODEL_LICENSE.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\MODEL_CARD.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\THIRD_PARTY_NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
; build.py 用 cargo-about 產生，見 installer/about.toml
Source: "..\build\CARGO_LICENSES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\川頁 設定"; Filename: "{app}\{#CyVer}\ChuanyeSettings.exe"

[Run]
Filename: "{app}\{#CyVer}\ChuanyeSettings.exe"; Parameters: "/enable"; Flags: runasoriginaluser waituntilterminated; StatusMsg: "正在啟用輸入法…"
Filename: "{app}\{#CyVer}\ChuanyeSettings.exe"; Parameters: "/default"; Flags: runasoriginaluser waituntilterminated; Tasks: setdefault
; 語音模型存在使用者資料夾，所以用安裝的使用者執行。已經下載過就不會再下載
Filename: "{app}\{#CyVer}\ChuanyeSettings.exe"; Parameters: "/voice"; Flags: runasoriginaluser waituntilterminated; Tasks: voice; StatusMsg: "正在下載語音聽寫的模型…"

[UninstallRun]
Filename: "{app}\{#CyVer}\ChuanyeSettings.exe"; Parameters: "/disable"; Flags: waituntilterminated; RunOnceId: "disable"

[Messages]
zhtw.FinishedLabel=安裝完成。%n%n按 Win + 空白鍵 切換到「川頁」即可開始使用。%n已經開著的程式若沒有出現新輸入法，重新開啟該程式即可。

[Code]
{ 刪除檔案。正在使用的檔案等重新開機後刪除 }
procedure Discard(const Path: String);
begin
  if FileExists(Path) and not DeleteFile(Path) then RestartReplace(Path, '');
end;

{ 刪除資料夾中符合名稱的檔案，保留 Keep }
procedure DiscardFiles(const Dir, Pattern, Keep: String);
var F: TFindRec;
begin
  if FindFirst(Dir + '\' + Pattern, F) then try
    repeat
      if (F.Attributes and FILE_ATTRIBUTE_DIRECTORY = 0) and (CompareText(F.Name, Keep) <> 0) then Discard(Dir + '\' + F.Name);
    until not FindNext(F);
  finally FindClose(F); end;
end;

{ 刪除空的資料夾。裡面有等待刪除的檔案時，也等重新開機；有其他檔案時 Windows 會保留它 }
procedure DiscardDir(const Dir: String);
begin
  if DirExists(Dir) and not RemoveDir(Dir) then RestartReplace(Dir, '');
end;

{ 已經開著的程式還載入 Dir 裡的 DLL 時，它的選單仍會開啟 Dir 裡的設定程式。放一個轉接程式，
  讓選單開啟新版的設定。它和舊 DLL 一起在重新開機後刪除 }
procedure ForwardSettings(const Dir: String);
var Path: String;
begin
  if not FileExists(Dir + '\Chuanye64.dll') and not FileExists(Dir + '\Chuanye32.dll') then exit;
  Path := Dir + '\ChuanyeSettings.exe';
  ExtractTemporaryFile('ChuanyeForward.exe');
  if CopyFile(ExpandConstant('{tmp}\ChuanyeForward.exe'), Path, False) then RestartReplace(Path, '');
end;

{ 刪除各版本的資料夾，保留 Keep。只處理名稱是版本號的資料夾 }
procedure DiscardVersions(const Root, Keep: String);
var F: TFindRec; Dir: String;
begin
  if FindFirst(Root + '\*.*.*', F) then try
    repeat
      if (F.Attributes and FILE_ATTRIBUTE_DIRECTORY <> 0) and (F.Name[1] >= '0') and (F.Name[1] <= '9') and (F.Name <> Keep) then begin
        Dir := Root + '\' + F.Name;
        DiscardFiles(Dir, 'Chuanye*', '');
        ForwardSettings(Dir);
        DiscardDir(Dir);
      end;
    until not FindNext(F);
  finally FindClose(F); end;
end;

{ 新版啟用之後才清理：這時已經沒有任何設定指向舊檔案 }
procedure CurStepChanged(CurStep: TSetupStep);
var App: String;
begin
  if CurStep <> ssDone then exit;
  App := ExpandConstant('{app}');
  DiscardVersions(App, '{#CyVer}');
  DiscardFiles(App, 'model-*.bin', '{#CyModel}');
  DiscardFiles(App, 'english-*.bin', '{#CyEnglish}');
  DiscardFiles(App, 'rerank-*.bin', '{#CyRerank}');
end;
