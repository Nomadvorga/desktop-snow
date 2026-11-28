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
- The graphics card draws the flakes. The tray menu sets how many frames a
  second: 60 to start with, up to one for every refresh of the screen. Each
  frame costs the same, so fewer frames mean less work for the processor and
  the graphics card. Point at the tray icon to see how many frames a second
  it really draws and how much of the processor it takes. "Test the load" in
  the menu tries each way of drawing for a few seconds and opens a table of
  what each one costs (`snow-load.txt`). If snow cannot start, the reason is written to
  `snow-error.txt` next to the program.
- Build: `cargo build --release` on Windows.
- Test: `cargo test`.
- Snow missing on some window, or lying in mid-air? Run `snow.exe --windows`;
  it writes `snow-windows.txt` next to the program with every window it sees
  and how it treats each one.
