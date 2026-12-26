// 語音聽寫的端對端測試：test_voice.exe <ChuanyeVoice_mock.exe> <wav> <毫秒> <預期文字.txt> [--direct-input]
// 用 WAV 檔代替麥克風，其他都是真的：快捷鍵、聆聽窗、語音模型、送出文字。
// 需要 CHUANYE_HOME（會寫入 config.ini）與 CHUANYE_VOICE_DIR。
#include <windows.h>
#include <imm.h>
#include <cstdlib>
#include "check.h"
#include "live_guard.h"
static HWND W, E, W2; static bool watching = false; static DWORD stolen = 0;
[[noreturn]] static void Quit(int code) { printf("%d checks, %d failures\n", checks, fails); fflush(stdout); ExitProcess(code); }   // 背景程式在 job 裡，跟著結束
static void Pump(DWORD ms) {
  const DWORD t = GetTickCount(); MSG m;
  do {
    while (PeekMessageW(&m, 0, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageW(&m); }
    if (g_userInput) { puts("ABORT: user input detected"); Quit(6); }
    if (watching && GetForegroundWindow() != W) stolen++;
    Sleep(5);
  } while (GetTickCount() - t < ms);
}
template <class F> static bool Wait(DWORD ms, F done) { const DWORD t = GetTickCount(); while (!done()) { if (GetTickCount() - t > ms) return false; Pump(20); } return true; }
static std::wstring Text(HWND h) { wchar_t b[2048]; GetWindowTextW(h, b, 2048); return b; }
// 測試用另一組快捷鍵，不會和使用者正在使用的川頁衝突：Ctrl + Alt + Shift + F9
static const int kKey = 0x0778; static const WORD kParts[] = {VK_CONTROL, VK_MENU, VK_SHIFT, VK_F9};
static void Press(const WORD* k, int n, bool down) {
  if (g_userInput) { puts("ABORT: user input detected"); Quit(6); }
  INPUT in[4] = {}; for (int i = 0; i < n; i++) { const WORD v = k[down ? i : n - 1 - i]; in[i].type = INPUT_KEYBOARD; in[i].ki = {v, (WORD)MapVirtualKeyW(v, 0), down ? 0u : (DWORD)KEYEVENTF_KEYUP, 0, 0}; }
  SendInput(n, in, sizeof(INPUT));
}
static void Tap() { Press(kParts, 4, true); Pump(60); Press(kParts, 4, false); }
static HWND App() { return FindWindowW(L"ChuanyeVoiceTest", nullptr); }
// 使用者自己的川頁也有一個隱藏的聆聽窗，類別名稱相同，所以只找測試程式的那一個
static HWND Overlay() {
  DWORD app = 0; if (HWND a = App()) GetWindowThreadProcessId(a, &app); else return nullptr;
  for (HWND h = nullptr; (h = FindWindowExW(nullptr, h, L"ChuanyeListening", nullptr));) { DWORD pid = 0; GetWindowThreadProcessId(h, &pid); if (pid == app) return IsWindowVisible(h) ? h : nullptr; }
  return nullptr;
}
// 聆聽窗在最上層：上面沒有測試視窗 W（後來才變成前景的置頂視窗），也沒有一般視窗
static bool OnTop(HWND o) {
  for (HWND h = GetWindow(o, GW_HWNDPREV); h; h = GetWindow(h, GW_HWNDPREV))
    if (h == W || IsWindowVisible(h) && !(GetWindowLongW(h, GWL_EXSTYLE) & WS_EX_TOPMOST)) return false;
  return true;
}
static HANDLE Start(HANDLE job, const std::wstring& exe, const std::wstring& wav) {
  std::wstring cmd = L"\"" + exe + L"\" \"" + wav + L"\""; STARTUPINFOW si = {}; si.cb = sizeof si; PROCESS_INFORMATION p;
  if (!CreateProcessW(nullptr, cmd.data(), nullptr, nullptr, FALSE, CREATE_SUSPENDED, nullptr, nullptr, &si, &p)) { printf("launch failed %lu\n", GetLastError()); Quit(2); }
  AssignProcessToJobObject(job, p.hProcess); ResumeThread(p.hThread); CloseHandle(p.hThread); return p.hProcess;
}
static std::wstring ReadExpected(const wchar_t* path) { char b[2048] = {}; FILE* f = _wfopen(path, L"rb"); if (!f) Quit(2); fread(b, 1, sizeof b - 1, f); fclose(f); wchar_t w[2048]; MultiByteToWideChar(CP_UTF8, 0, b, -1, w, 2048); return w; }
// 剪貼簿只有純文字（或是空的）時才能完整還原
static bool PlainClipboard() { if (!OpenClipboard(W)) return false; bool plain = true; for (UINT f = 0; (f = EnumClipboardFormats(f));) plain &= f == CF_UNICODETEXT || f == CF_TEXT || f == CF_OEMTEXT || f == CF_LOCALE; CloseClipboard(); return plain; }
static std::wstring GetClip() { std::wstring s; for (int i = 0; i < 20 && !OpenClipboard(W); i++) Sleep(10); if (HANDLE h = GetClipboardData(CF_UNICODETEXT)) { s = (wchar_t*)GlobalLock(h); GlobalUnlock(h); } CloseClipboard(); return s; }
static void SetClip(const std::wstring& s) { for (int i = 0; i < 20 && !OpenClipboard(W); i++) Sleep(10); EmptyClipboard(); if (!s.empty()) { HGLOBAL h = GlobalAlloc(GMEM_MOVEABLE, (s.size() + 1) * 2); memcpy(GlobalLock(h), s.c_str(), (s.size() + 1) * 2); GlobalUnlock(h); SetClipboardData(CF_UNICODETEXT, h); } CloseClipboard(); }
int wmain(int argc, wchar_t** argv) {
  if (argc < 5) return 2;
  setvbuf(stdout, nullptr, _IONBF, 0);
  // 只停用測試執行緒的輸入法，讓 EDIT 直接接收聽寫送來的 Unicode 字元。
  if (argc > 5 && !wcscmp(argv[5], L"--direct-input")) OK(ImmDisableIME(GetCurrentThreadId()));
  SetProcessDPIAware(); const std::wstring exe = argv[1], wav = argv[2], want = ReadExpected(argv[4]); const DWORD speech = wcstoul(argv[3], nullptr, 10);
  wchar_t home[MAX_PATH]; if (!GetEnvironmentVariableW(L"CHUANYE_HOME", home, MAX_PATH)) { puts("CHUANYE_HOME is not set"); return 2; }
  wchar_t key[16]; swprintf(key, 16, L"%d", kKey); WritePrivateProfileStringW(L"chuanye", L"voice_key", key, (std::wstring(home) + L"\\config.ini").c_str());
  WaitIdleAndGuard();
  HANDLE job = CreateJobObjectW(nullptr, nullptr); JOBOBJECT_EXTENDED_LIMIT_INFORMATION li = {}; li.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE; SetInformationJobObject(job, JobObjectExtendedLimitInformation, &li, sizeof li);
  W = CreateWindowExW(WS_EX_TOPMOST, L"STATIC", L"川頁 語音聽寫測試", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 200, 200, 700, 300, 0, 0, 0, 0);
  E = CreateWindowExW(0, L"EDIT", L"", WS_CHILD | WS_VISIBLE | ES_MULTILINE, 10, 10, 660, 240, W, 0, 0, 0);
  HANDLE first = Start(job, exe, wav); OK(Wait(5000, App)); Pump(300);
  if (!BringToFront(W)) Quit(4);
  SetFocus(E); Pump(300); watching = true;

  puts("-- tap, speak, tap"); DWORD t = GetTickCount();
  Tap(); OK(Wait(1000, Overlay)); printf("overlay after %lu ms\n", GetTickCount() - t); OK(OnTop(Overlay()));
  // Windows 會逐字派送 Unicode 按鍵。等整句到齊，避免後面的字落入下一個測試。
  auto complete = [&] { return Text(E).size() >= want.size(); };
  Pump(speech); EQ(Text(E), L""); t = GetTickCount(); Tap(); OK(Wait(90000, complete)); printf("text after %lu ms\n", GetTickCount() - t);
  Pump(500); EQ(Text(E), want); OK(!Overlay()); OK(GetFocus() == E); OK(GetForegroundWindow() == W); OK(stolen == 0);

  puts("-- Esc while listening"); SetWindowTextW(E, L"");
  const WORD esc = VK_ESCAPE; Tap(); OK(Wait(1000, Overlay)); OK(OnTop(Overlay())); Pump(1000); Press(&esc, 1, true); Pump(60); Press(&esc, 1, false);
  OK(Wait(1000, [] { return !Overlay(); })); Pump(2000); EQ(Text(E), L""); OK(GetForegroundWindow() == W);

  puts("-- hold to talk"); Press(kParts, 4, true); OK(Wait(1000, Overlay)); Pump(speech); Press(kParts, 4, false);
  OK(Wait(30000, complete)); Pump(500); EQ(Text(E), want); OK(stolen == 0);

  puts("-- window changed"); SetWindowTextW(E, L"");
  if (PlainClipboard()) {
    const std::wstring saved = GetClip();
    Tap(); OK(Wait(1000, Overlay)); Pump(speech); watching = false;
    W2 = CreateWindowExW(WS_EX_TOPMOST, L"EDIT", L"", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 300, 550, 500, 200, 0, 0, 0, 0); SetForegroundWindow(W2); SetFocus(W2); Pump(300); OK(GetForegroundWindow() == W2);
    const DWORD serial = GetClipboardSequenceNumber(); Tap(); OK(Wait(30000, [&] { return GetClipboardSequenceNumber() != serial; })); Pump(500);
    EQ(GetClip(), want); EQ(Text(E), L""); EQ(Text(W2), L""); OK(Overlay()); SetClip(saved); DestroyWindow(W2); BringToFront(W); SetFocus(E);
  } else puts("SKIPPED this part: the clipboard has content that cannot be restored");

  puts("-- new copy replaces the old one"); HANDLE second = Start(job, exe, wav); OK(WaitForSingleObject(first, 15000) == WAIT_OBJECT_0); OK(Wait(5000, App)); OK(WaitForSingleObject(second, 500) == WAIT_TIMEOUT);
  t = GetTickCount(); PostMessageW(App(), WM_CLOSE, 0, 0); OK(WaitForSingleObject(second, 5000) == WAIT_OBJECT_0); printf("closed after %lu ms\n", GetTickCount() - t);
  Quit(fails != 0);
}
