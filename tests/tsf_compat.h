// mingw-w64 的 msctf.h / ctfutb.h 未收錄的 TSF 介面與 GUID。數值核對自 microsoft/windows-rs。
#pragma once
#include <windows.h>
#include <msctf.h>
#include <ctfutb.h>
#define CY_GUID(n, a, b, c, d0, d1, d2, d3, d4, d5, d6, d7) inline const GUID n = {a, b, c, {d0, d1, d2, d3, d4, d5, d6, d7}}
CY_GUID(IID_TipEx, 0x6e4e2102, 0xf9cd, 0x433d, 0xb4, 0x96, 0x30, 0x3c, 0xe0, 0x3a, 0x65, 0x07);
CY_GUID(IID_AttrProvider, 0xfee47777, 0x163c, 0x4769, 0x99, 0x6a, 0x6e, 0x9c, 0x50, 0xad, 0x8f, 0x54);
CY_GUID(GUID_ConvMode, 0xccf05dd8, 0x4a87, 0x11d7, 0xa6, 0xe2, 0x00, 0x06, 0x5b, 0x84, 0x43, 0x5c);
constexpr DWORD kConvNative = 1;

struct ITipEx : ITfTextInputProcessor { virtual HRESULT STDMETHODCALLTYPE ActivateEx(ITfThreadMgr*, TfClientId, DWORD) = 0; };
struct IAttrProvider : IUnknown {
  virtual HRESULT STDMETHODCALLTYPE EnumDisplayAttributeInfo(IEnumTfDisplayAttributeInfo**) = 0;
  virtual HRESULT STDMETHODCALLTYPE GetDisplayAttributeInfo(REFGUID, ITfDisplayAttributeInfo**) = 0;
};
template <class T> struct Com {   // 極簡 ComPtr
  T* p = nullptr;
  Com() = default;
  Com(T* q) : p(q) { if (p) p->AddRef(); }
  Com(const Com& o) : Com(o.p) {}
  Com& operator=(const Com& o) { if (o.p) o.p->AddRef(); reset(); p = o.p; return *this; }
  ~Com() { reset(); }
  void reset() { T* q = p; p = nullptr; if (q) q->Release(); }
  T** out() { reset(); return &p; }
  void** vout() { reset(); return (void**)&p; }
  T* operator->() const { return p; }
  explicit operator bool() const { return p != nullptr; }
};
