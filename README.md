# Desktop snow

Snow falling over the Windows desktop. It settles on top of your windows and
the taskbar, and drops off when a window moves, changes size or closes. Flakes
swerve around the mouse and follow it when it moves, and sweeping the mouse
through a pile brushes the snow off. Clicks pass through it, and it uses one small dependency (the `windows` crate).

- Run: download `snow.exe` from the latest [build](../../actions) (artifact
  `snow`) and start it.
- The tray icon's menu sets how much snow falls (light to blizzard) and the
  wind, pauses the snow, shakes it off the windows, starts it with Windows,
  and quits. The amount and wind are remembered.
- Only one copy runs at a time; starting it again does nothing.
- The graphics card draws the flakes. What the snow costs is Windows
  blending the desktop again for every frame, so the tray menu sets how many
  frames a second: 60 to start with, 30 for the lightest load. Measured on an
  RTX 3060 at 1080p, 30 frames add about 1 watt, 60 about 3, and faster
  settings take the card out of its low-power state (about 13). Task Manager's
  GPU percentage says little here: an idle card lowers its clock, which makes
  light work look heavy.
- Point at the tray icon to see how many frames a second it really draws and
  how much of the processor it takes. `snow.exe --load-test` draws at each
  frame rate for a few seconds, writes the cost of each to `snow-load.txt`
  next to the program (with graphics card load and watts on NVIDIA cards)
  and quits.
- If snow cannot start, the reason is written to `snow-error.txt` next to the
  program.
- Build: `cargo build --release` on Windows.
- Test: `cargo test`.
- Snow missing on some window, or lying in mid-air? Run `snow.exe --windows`;
  it writes `snow-windows.txt` next to the program with every window it sees
  and how it treats each one.
