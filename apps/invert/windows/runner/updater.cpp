// In-place updates on Windows with WinSparkle (https://winsparkle.org), the Windows port of Sparkle, as
// open-pakon's pakon-app winsparkle.rs does them. tool/windows/build.sh puts WinSparkle.dll beside the .exe and
// compiles in INVERT_FEED (the releases repository's latest appcast-windows.xml), INVERT_SPARKLE_KEY (the
// EdDSA key the feed's installers are signed with: packaging/macos/sparkle-public-key, as open-pakon's) and
// INVERT_VERSION. The DLL is loaded at run time, so a build without it links nothing and has no updater.
//
// WinSparkle checks on its own schedule, downloads and verifies the installer, runs
// `Pakon-Invert-Setup.exe /S /UPDATE` and asks the app to close: the window gets WM_CLOSE, so the app saves
// its session as on any quit. The installer waits for the .exe to exit and starts the new one.
#include "updater.h"

#include <string>

namespace {

#if defined(INVERT_FEED) && defined(INVERT_SPARKLE_KEY) && defined(INVERT_VERSION)

// WinSparkle's C API (include/winsparkle.h, 0.9)
using SetString = void(__cdecl*)(const char*);
using SetKey = int(__cdecl*)(const char*);
using SetDetails = void(__cdecl*)(const wchar_t*, const wchar_t*, const wchar_t*);
using SetInt = void(__cdecl*)(int);
using CanShutdown = int(__cdecl*)();
using Callback = void(__cdecl*)();
using SetCanShutdown = void(__cdecl*)(CanShutdown);
using SetCallback = void(__cdecl*)(Callback);

HWND g_window = nullptr;
Callback g_cleanup = nullptr;

// Called from WinSparkle's thread: nothing here has to finish first (the session is saved on close).
int __cdecl CanQuit() { return 1; }

void __cdecl Quit() {
  if (g_window) ::PostMessageW(g_window, WM_CLOSE, 0, 0);
}

std::wstring Widen(const char* s) {
  int n = ::MultiByteToWideChar(CP_UTF8, 0, s, -1, nullptr, 0);
  std::wstring w(n > 0 ? n - 1 : 0, L'\0');
  if (n > 1) ::MultiByteToWideChar(CP_UTF8, 0, s, -1, w.data(), n);
  return w;
}

template <typename F>
F Proc(HMODULE dll, const char* name) {
  return reinterpret_cast<F>(reinterpret_cast<void*>(::GetProcAddress(dll, name)));
}

#endif

}  // namespace

void StartUpdater(HWND window) {
#if defined(INVERT_FEED) && defined(INVERT_SPARKLE_KEY) && defined(INVERT_VERSION)
  wchar_t exe[MAX_PATH];
  DWORD len = ::GetModuleFileNameW(nullptr, exe, MAX_PATH);
  if (len == 0 || len >= MAX_PATH) return;
  std::wstring path(exe, len);
  path = path.substr(0, path.find_last_of(L"\\/") + 1) + L"WinSparkle.dll";
  HMODULE dll = ::LoadLibraryW(path.c_str());
  if (!dll) return;
  auto set_url = Proc<SetString>(dll, "win_sparkle_set_appcast_url");
  auto set_key = Proc<SetKey>(dll, "win_sparkle_set_eddsa_public_key");
  auto set_details = Proc<SetDetails>(dll, "win_sparkle_set_app_details");
  auto set_auto = Proc<SetInt>(dll, "win_sparkle_set_automatic_check_for_updates");
  auto set_can_quit = Proc<SetCanShutdown>(dll, "win_sparkle_set_can_shutdown_callback");
  auto set_quit = Proc<SetCallback>(dll, "win_sparkle_set_shutdown_request_callback");
  auto init = Proc<Callback>(dll, "win_sparkle_init");
  auto cleanup = Proc<Callback>(dll, "win_sparkle_cleanup");
  if (!set_url || !set_key || !set_details || !set_auto || !set_can_quit || !set_quit || !init || !cleanup) return;
  // every setting before win_sparkle_init, on the main thread
  set_url(INVERT_FEED);
  if (set_key(INVERT_SPARKLE_KEY) != 1) return;
  set_details(L"Pakon", L"Pakon Invert", Widen(INVERT_VERSION).c_str());
  // check without first asking whether to (as the Mac app, SUEnableAutomaticChecks)
  set_auto(1);
  g_window = window;
  set_can_quit(CanQuit);
  set_quit(Quit);
  init();
  g_cleanup = cleanup;
#else
  (void)window;
#endif
}

void StopUpdater() {
#if defined(INVERT_FEED) && defined(INVERT_SPARKLE_KEY) && defined(INVERT_VERSION)
  if (g_cleanup) g_cleanup();
#endif
}
