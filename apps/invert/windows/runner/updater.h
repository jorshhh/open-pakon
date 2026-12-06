#ifndef RUNNER_UPDATER_H_
#define RUNNER_UPDATER_H_

#include <windows.h>

// In-place updates with WinSparkle (updater.cpp): start it for the app's top-level |window|, which it asks to
// close when an update is ready to install. Does nothing in a build without the feed (development, MSVC).
void StartUpdater(HWND window);

// Stop WinSparkle, when the app quits.
void StopUpdater();

#endif  // RUNNER_UPDATER_H_
