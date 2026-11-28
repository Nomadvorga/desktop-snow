# Desktop snow

Snow falling over the Windows desktop. It settles on top of your windows and
the taskbar, and drops off when a window moves, changes size or closes. Flakes
swerve around the mouse and follow it when it moves, and sweeping the mouse
through a pile brushes the snow off. Clicks pass through it, and it uses one small dependency (the `windows` crate).

- Run: download `snow.exe` from the latest [build](../../actions) (artifact
  `snow`) and start it. Quit from the tray icon.
- Build: `cargo build --release` on Windows.
- Test: `cargo test`.
- Snow missing on some window, or lying in mid-air? Run `snow.exe --windows`;
  it writes `snow-windows.txt` next to the program with every window it sees
  and how it treats each one.
