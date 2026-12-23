# Controls

Keyboard, mouse, touch and gamepad controls on every platform.

- [Desktop and web](#desktop-and-web): keyboard, mouse, touch
- [Apps](#apps): keys that work inside one app
- [PSP](#psp): the console's buttons
- [Unreal Engine 5 and other C hosts](#unreal-engine-5-and-other-c-hosts)

Game controllers are not read on the desktop or on the web. The PSP uses its
own buttons, and a C host can send button events itself.

## Desktop and web

The *dashboard* is the screen with the app icons. In skins without windows an
open app fills the screen; everything else is the same.

### On the dashboard

| Key | Action |
|---|---|
| Arrows, Enter | Choose an icon, open it |
| Space, Page Down / Page Up | Next page of icons, next / previous page |
| Q / E | Next tab at the top / next media tab, in skins that have them |
| F1 | Full-screen terminal, and back |
| F2 | On-screen keyboard |
| Esc | On a media page, back to the icons. On the icons, desktop: quit (press twice if windows are minimized); web: nothing |

### Windows and menus

The last column is what to use where a browser or the operating system keeps
the first shortcut for itself. *Super* is the Windows or Command key.

| Action | Keys | Also |
|---|---|---|
| Start menu; type to search it | Ctrl+Esc | Alt+F1 |
| Switch windows (add Shift to go backwards) | Alt+Tab | Alt+` |
| Close the window | Alt+F4, Super+W | Ctrl+Alt+W |
| Menu of the window | Super+Space | Ctrl+Alt+Space |
| Snap to the left / right half | Super+Left / Right | Ctrl+Alt+Left / Right |
| Maximize | Super+Up | Ctrl+Alt+Up |
| Restore, then minimize | Super+Down | Ctrl+Alt+Down |
| Next tiling layout | Super+T | Ctrl+Alt+T |
| Window full screen, and back | F11 | |
| Back out of what the app is doing, then close it | Esc | |

On the desktop, Alt+F4 with no window open quits.

### Mouse and touch

| Do this | To |
|---|---|
| Click or tap an icon | Open it. In a few skins the first click selects and the second opens |
| Right-click; on a touch screen hold for half a second | Menu of an icon, the desktop, a title bar or a taskbar button |
| Drag a title bar | Move the window; let go at a screen edge or corner to snap it |
| Drag a window edge | Resize |
| Double-click a title bar | Maximize, and back |
| Click a taskbar button | Bring the window to the front, or minimize it |
| Turn the wheel (or swipe on a touch screen) | Scroll the window under the pointer; on the bare desktop, change page |
| Drag sideways on the bare desktop | Change page |
| Drag an icon | Move it, in skins with free icon placement (`desktop`, `xp`, `win95`, `psix-tribute`) |
| Click a notification | Dismiss it |

### On-screen keyboard

Arrows move, Enter types the character, Space changes the character set, F1
accepts the text and Esc cancels.

## Apps

These work with a keyboard, on the desktop and the web. Everything can be
clicked too. Up, Down and Enter work in every list, and F10 opens the menu bar
of an app that has one.

| App | Keys |
|---|---|
| Terminal | Line editing, history and completion: [terminal-commands.md](terminal-commands.md#line-editing) |
| Browser | Ctrl+L or F6 address bar; Alt+Left / Right back, forward; F5 or Ctrl+R reload; Ctrl+F or F3 find in the page; Ctrl+`+` / Ctrl+`-` / Ctrl+0 zoom; Ctrl+D bookmark the page; Ctrl+B bookmarks; Ctrl+H history; Page Up / Down, Home, End; Tab next link or field; Space reader mode; Esc stop loading, leave a field, back; Ctrl+A / C / X / V |
| File Manager | Enter open; Backspace parent folder; Space mark; F2 rename; F4 edit; Delete; Ctrl+C / X / V, Ctrl+A, Ctrl+F find; Ctrl+Shift+N new folder |
| Text Editor | Ctrl+N new, Ctrl+S save, Ctrl+Shift+S save as; Ctrl+Z / Y undo, redo; Ctrl+F / H find, replace, F3 next match; Ctrl+G go to line; Ctrl+A / C / X / V |
| Paint | `[` `]` brush size; Ctrl+S, Ctrl+Z, Ctrl+Y |
| Photo Viewer | Left / Right previous, next picture; Space zoom; R rotate; F1 slide show |
| Music Player | Space queue or pause; F1 pause; Left / Right track; `[` `]` 10 seconds back, forward; F2 shuffle |
| Internet Radio | Enter tune in; Left / Right or `-` `+` volume; Space favourite; F1 stop |
| TV Guide | Enter tune in, again for full screen; Space or M mute; `-` `+` volume; Home or N now; F2 or R retry |
| Calculator | Type the sum; Enter `=`; Esc clear |
| Games | Arrows; P or F1 pause; N or F2 new game; Esc back to the list. Brickfall: Up rotate, Enter or Space drop. Minefield: F flag |

## PSP

| Button | Action |
|---|---|
| Analog stick | Move the pointer |
| Cross | Open or press what is under the pointer |
| Circle | Leave full screen; again: close the window |
| Start | Window full screen, and back; terminal when no window is open |
| Select | Minimize the window |
| L / R | Previous / next window |
| L + R | Close all windows |
| D-pad | Change dashboard page; move inside a full-screen app |
| Square | In the terminal, open the system keyboard |
| R while the console boots | Start the recovery program, if installed |

What the buttons do in a full-screen game, the browser and the music player is
in [psp-architecture.md](psp-architecture.md#controls). The overlay plugin,
which draws a menu over a running game, opens with the NOTE button
([psp-plugin.md](psp-plugin.md#controls)).

## Unreal Engine 5 and other C hosts

The host decides: it passes pointer, button, key and text events to
`oasis_send_input`. The event codes are in
[ffi-integration.md](ffi-integration.md).
