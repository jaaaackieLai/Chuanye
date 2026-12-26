// 更新後不重新開機、不重開程式：已經載入的 DLL 要把工作交給登錄的新版。不需安裝，不搶前景。
// test_upgrade.exe <安裝資料夾> <DLL 檔名> [--front]，資料夾由 tests/run.py 的 upgrade 準備
// --front：視窗放到前景，用真正的焦點切換。不送出真實按鍵
// 登錄值用 RegOverridePredefKey 覆寫，只影響這個行程。
#include <initguid.h>
#include "ids.h"
#include "tsf_compat.h"
#include "check.h"
#include "live_guard.h"
#include "typing.h"
#include <richedit.h>
static HWND W, E, E2;
static Com<ITfThreadMgr> tm; static Com<ITfKeyEventSink> sink;
// 交給輸入法的 ITfThreadMgr：記下按鍵接收者。測試視窗不在前景，ITfKeystrokeMgr 不會轉送按鍵，所以由測試直接呼叫接收者
struct Manager final : ITfThreadMgr, ITfKeystrokeMgr {
  ULONG refs = 1;
  STDMETHODIMP QueryInterface(REFIID i, void** o) override { if (i == IID_IUnknown || i == IID_ITfThreadMgr) *o = (ITfThreadMgr*)this; else if (i == IID_ITfKeystrokeMgr) *o = (ITfKeystrokeMgr*)this; else return tm->QueryInterface(i, o); AddRef(); return S_OK; }
  STDMETHODIMP_(ULONG) AddRef() override { return ++refs; } STDMETHODIMP_(ULONG) Release() override { return --refs; }
  STDMETHODIMP Activate(TfClientId* t) override { return tm->Activate(t); } STDMETHODIMP Deactivate() override { return tm->Deactivate(); }
  STDMETHODIMP CreateDocumentMgr(ITfDocumentMgr** d) override { return tm->CreateDocumentMgr(d); } STDMETHODIMP EnumDocumentMgrs(IEnumTfDocumentMgrs** e) override { return tm->EnumDocumentMgrs(e); }
  STDMETHODIMP GetFocus(ITfDocumentMgr** d) override { return tm->GetFocus(d); } STDMETHODIMP SetFocus(ITfDocumentMgr* d) override { return tm->SetFocus(d); }
  STDMETHODIMP AssociateFocus(HWND h, ITfDocumentMgr* n, ITfDocumentMgr** p) override { return tm->AssociateFocus(h, n, p); } STDMETHODIMP IsThreadFocus(WINBOOL* f) override { return tm->IsThreadFocus(f); }
  STDMETHODIMP GetFunctionProvider(REFCLSID c, ITfFunctionProvider** p) override { return tm->GetFunctionProvider(c, p); } STDMETHODIMP EnumFunctionProviders(IEnumTfFunctionProviders** e) override { return tm->EnumFunctionProviders(e); }
  STDMETHODIMP GetGlobalCompartment(ITfCompartmentMgr** c) override { return tm->GetGlobalCompartment(c); }
  STDMETHODIMP AdviseKeyEventSink(TfClientId, ITfKeyEventSink* k, WINBOOL) override { OK(!sink); k->QueryInterface(IID_ITfKeyEventSink, sink.vout()); return S_OK; }   // 同時只能有一個
  STDMETHODIMP UnadviseKeyEventSink(TfClientId) override { OK(!!sink); sink.reset(); return S_OK; }
  STDMETHODIMP GetForeground(CLSID*) override { return E_NOTIMPL; } STDMETHODIMP TestKeyDown(WPARAM, LPARAM, WINBOOL*) override { return E_NOTIMPL; } STDMETHODIMP TestKeyUp(WPARAM, LPARAM, WINBOOL*) override { return E_NOTIMPL; }
  STDMETHODIMP KeyDown(WPARAM, LPARAM, WINBOOL*) override { return E_NOTIMPL; } STDMETHODIMP KeyUp(WPARAM, LPARAM, WINBOOL*) override { return E_NOTIMPL; }
  STDMETHODIMP GetPreservedKey(ITfContext*, const TF_PRESERVEDKEY*, GUID*) override { return E_NOTIMPL; } STDMETHODIMP IsPreservedKey(REFGUID, const TF_PRESERVEDKEY*, WINBOOL*) override { return E_NOTIMPL; }
  STDMETHODIMP PreserveKey(TfClientId, REFGUID, const TF_PRESERVEDKEY*, const WCHAR*, ULONG) override { return E_NOTIMPL; } STDMETHODIMP UnpreserveKey(REFGUID, const TF_PRESERVEDKEY*) override { return E_NOTIMPL; }
  STDMETHODIMP SetPreservedKeyDescription(REFGUID, const WCHAR*, ULONG) override { return E_NOTIMPL; } STDMETHODIMP GetPreservedKeyDescription(REFGUID, BSTR*) override { return E_NOTIMPL; } STDMETHODIMP SimulatePreservedKey(ITfContext*, REFGUID, WINBOOL*) override { return E_NOTIMPL; }
};
static Manager manager;
static void Pump(int ms) { DWORD t = GetTickCount(); MSG m; do { while (PeekMessageW(&m, 0, 0, 0, PM_REMOVE)) { TranslateMessage(&m); DispatchMessageW(&m); } Sleep(1); } while (GetTickCount() - t < (DWORD)ms); }
static std::wstring Text() { wchar_t b[256]; GetWindowTextW(E, b, 256); return b; }
static bool Key(int vk) {
  Com<ITfDocumentMgr> d; Com<ITfContext> c; if (!sink || FAILED(tm->GetFocus(d.out())) || !d || FAILED(d->GetTop(c.out())) || !c) return false;
  Com<ITfKeyEventSink> k; sink->QueryInterface(IID_ITfKeyEventSink, k.vout()); WINBOOL t = 0, e = 0, u; BYTE none[256] = {}; SetKeyboardState(none);   // 使用者可能正按著 Alt，新的執行緒會沿用
  k->OnTestKeyDown(c.p, vk, 0, &t); if (t) k->OnKeyDown(c.p, vk, 0, &e); k->OnTestKeyUp(c.p, vk, 0, &u); Pump(5); return e; }
static void Type(const char* s) { for (; *s; s++) Key(StrokeOf(*s).vk); }
// 換到另一份文件再換回來。視窗不在前景時 Windows 不通知輸入法，所以背景模式由測試直接通知
static bool front = false;
static void Refocus() {
  if (front) { if (GetForegroundWindow() != W) { puts("ABORT: test window lost foreground"); ExitProcess(4); } SetFocus(E2); Pump(50); SetFocus(E); Pump(200); return; }
  Com<ITfDocumentMgr> d; Com<ITfThreadMgrEventSink> s; OK(tm->GetFocus(d.out()) == S_OK); if (sink) sink->QueryInterface(IID_ITfThreadMgrEventSink, s.vout()); if (s) s->OnSetFocus(d.p, nullptr); Pump(200); }
// 候選窗由哪一份 DLL 建立，就是哪一份在工作
// 執行緒失去焦點時，輸入法會關閉候選窗，例如使用者剛好切換視窗。所以找不到候選窗時再試，最多 3 次。找到別的 DLL 不重試
static HMODULE Working() {
  HMODULE m = nullptr;
  for (int i = 0; i < 3 && !m; i++) {
    if (i) { printf("no candidate window, try again: text [%s] focus %d foreground %d\n", U(Text()).c_str(), GetFocus() == E, GetForegroundWindow() == W); Pump(200); }
    SetWindowTextW(E, L""); Type("su3"); Key(VK_DOWN);
    if (HWND h = ShownCandidate()) m = (HMODULE)GetWindowLongPtrW(h, GWLP_HINSTANCE);
    Key(VK_ESCAPE); Key(VK_ESCAPE); Key(VK_ESCAPE);
  }
  SetWindowTextW(E, L""); return m;
}
static HKEY hive;
static void Install(const wchar_t* dll) {
  HKEY k; RegCreateKeyExW(hive, L"SOFTWARE\\Classes\\CLSID\\{7B0E5D0C-3E5B-4C53-9A0F-6D1B8E2F4A71}\\InprocServer32", 0, 0, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, 0, &k, 0);
  if (dll) RegSetValueExW(k, nullptr, 0, REG_SZ, (const BYTE*)dll, (DWORD)(wcslen(dll) + 1) * 2); else RegDeleteValueW(k, nullptr);
  RegCloseKey(k); }
static LONG Mode(REFGUID id, LONG set = -1) {
  Com<ITfCompartmentMgr> cm; Com<ITfCompartment> c; tm->QueryInterface(IID_ITfCompartmentMgr, cm.vout()); cm->GetCompartment(id, c.out());
  VARIANT v; VariantInit(&v); if (set >= 0) { TfClientId t; tm->Activate(&t); v.vt = VT_I4; v.lVal = set; c->SetValue(t, &v); tm->Deactivate(); Pump(10); }
  c->GetValue(&v); return v.vt == VT_I4 ? v.lVal : -1; }
int wmain(int argc, wchar_t** argv) {
  if (argc < 3) return 2;
  front = argc > 3; if (front) WaitIdleAndGuard();
  const std::wstring root = argv[1], name = argv[2]; auto at = [&](const wchar_t* version) { return root + L"\\" + version + L"\\" + name; };
  const std::wstring v1 = at(L"1.0.0"), v2 = at(L"2.0.0");
  const HWND before = GetForegroundWindow(); CoInitialize(nullptr); LoadLibraryW(L"Msftedit.dll"); wchar_t sub[64]; swprintf(sub, 64, L"Software\\ChuanyeUpgradeTest%lu", GetCurrentProcessId());
  RegCreateKeyExW(HKEY_CURRENT_USER, sub, 0, 0, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, 0, &hive, 0);
  HMODULE dll = LoadLibraryW(v1.c_str()); if (!dll) { printf("load failed %lu\n", GetLastError()); return 2; }
  using Get = HRESULT(WINAPI*)(REFCLSID, REFIID, void**); using Can = HRESULT(WINAPI*)();
  auto make = [&] { Com<IClassFactory> cf; Com<ITipEx> t; OK(((Get)(void*)GetProcAddress(dll, "DllGetClassObject"))(CLSID_Chuanye, IID_IClassFactory, cf.vout()) == S_OK); OK(cf->CreateInstance(nullptr, IID_TipEx, t.vout()) == S_OK); return t; };
  OK(CoCreateInstance(CLSID_TF_ThreadMgr, nullptr, CLSCTX_INPROC_SERVER, IID_ITfThreadMgr, tm.vout()) == S_OK); TfClientId tid = 0; OK(tm->Activate(&tid) == S_OK);
  W = CreateWindowExW(0, L"STATIC", L"川頁 自動測試", WS_OVERLAPPEDWINDOW, 200, 200, 400, 300, 0, 0, 0, 0); ShowWindow(W, SW_SHOWNOACTIVATE);
  for (HWND* e : {&E, &E2}) { *e = CreateWindowExW(0, L"RICHEDIT50W", L"", WS_CHILD | WS_VISIBLE | ES_MULTILINE, 10, e == &E ? 10 : 150, 360, 100, W, 0, 0, 0); SendMessageW(*e, EM_SETEDITSTYLE, SES_USECTF, SES_USECTF); }
  if (front) BringToFront(W);
  if (front) SetFocus(E); else if (!FocusBehind(W, E, before)) return 4;
  Pump(200); OK(RegOverridePredefKey(HKEY_LOCAL_MACHINE, hive) == 0);
  Install(v1.c_str()); auto tip = make(); OK(tip->ActivateEx(&manager, tid, 0) == S_OK);
  OK(Working() == dll); Refocus(); OK(Working() == dll);                       // 沒有新版
  Install(nullptr); Refocus(); OK(Working() == dll);                           // 解除安裝後
  Install(at(L"bad").c_str()); Refocus(); OK(Working() == dll);   // 不是輸入法的 DLL
  Install(at(L"3.0.0").c_str()); Refocus(); OK(Working() == dll);      // 檔案不存在
  { wchar_t dev[MAX_PATH]; GetFullPathNameW((root + L"\\..\\..\\" + name).c_str(), MAX_PATH, dev, nullptr); Install(dev); Refocus(); OK(Working() == dll); OK(!GetModuleHandleW(dev)); }   // 不在同一個安裝資料夾
  // 正在組字時安裝新版：不打斷，換焦點後才交接。中英模式不變
  Type("su3cl3"); EQ(Text(), L"你好"); Install(v2.c_str()); Pump(200); Type("g4"); OK(Text().size() == 3); OK(!GetModuleHandleW(v2.c_str())); std::wstring typed = Text();
  Key(VK_RETURN); EQ(Text(), typed); LONG conv = Mode(GUID_ConvMode); OK(conv & kConvNative); Mode(GUID_ConvMode, conv & ~kConvNative); OK(!Key('A'));
  Refocus(); HMODULE next = GetModuleHandleW(v2.c_str()); OK(next && next != dll); OK(!(Mode(GUID_ConvMode) & kConvNative)); OK(!Key('A')); EQ(Text(), typed);
  Mode(GUID_ConvMode, conv); OK(Working() == next); SetWindowTextW(E, L""); Type("su3cl3g4ru,4"); Key(VK_RETURN); EQ(Text(), L"你好世界");
  Refocus(); OK(Working() == next);
  // TSF 停用後再啟用同一個物件，以及舊 DLL 建立的新物件：都直接使用新版
  OK(tip->Deactivate() == S_OK); OK(!Key('S')); OK(tip->ActivateEx(&manager, tid, 0) == S_OK); OK(Working() == next); OK(tip->Deactivate() == S_OK);
  tip.reset(); tip = make(); OK(tip->ActivateEx(&manager, tid, 0) == S_OK); OK(Working() == next); OK(tip->Deactivate() == S_OK); tip.reset(); Pump(50);
  for (HMODULE m : {dll, next}) OK(m && ((Can)(void*)GetProcAddress(m, "DllCanUnloadNow"))() == S_OK);
  RegOverridePredefKey(HKEY_LOCAL_MACHINE, nullptr); RegCloseKey(hive); RegDeleteTreeW(HKEY_CURRENT_USER, sub); DestroyWindow(W); tm->Deactivate(); tm.reset();
  OK(!sink); OK(manager.refs == 1);
  printf("%d checks, %d failures\n", checks, fails); return fails != 0;
}
