# Keys for a window over the player (control API `input.keyboard.claim_keys`)

On a TV box a player fills the screen and has the keyboard focus. A channel list or a menu lies over it for a while, takes the arrows, OK, and Back, and goes away again. Two parts do this: an ordinary window over the player, which gets the keys while it is open, and claims, which send chosen keys to the client while it is closed.

## The window over the player

The list is an ordinary window that niri floats over the full-screen one. This rule makes it so, here for the app id `list`:

```kdl
window-rule {
    match app-id="^list$"
    open-floating true
    open-fullscreen false
    open-focused false
    default-column-width { proportion 1.0; }
    default-window-height { proportion 1.0; }
    default-floating-position x=0 y=0 relative-to="top-left"
    focus-ring { off; }
    border { off; }
    shadow { off; }
}
```

- **Open and close** with `windows.show(id)` and `windows.hide(id)`. A hidden window stays mapped, so its last picture is on screen with the next frame.
- **Keys.** An open list has the keyboard focus: every key comes to it as to any window, from a remote, a keyboard or `input.keyboard.press_keys`. When it is hidden, closes or its process dies, the focus goes back to the player.
- **The player goes on.** It keeps its size and its full-screen state and is told only that it lost the focus.
- **Translucent.** The window draws with an alpha channel and declares no opaque region. niri puts no background behind it: `draw-border-with-background` concerns only a border, which is off here.
- **At the start** `open-focused false` keeps the list from taking the focus. niri draws floating windows over a full-screen one only while a floating window has the focus, so it stays unseen over the player. With no player on the workspace it is seen: hide it once it is mapped.
- **Never full screen.** The list must not ask for full screen or maximize itself: niri then tiles it beside the player instead of floating it.

A `windows.show` or `windows.focus` of another window takes the focus from an open list, and niri stops drawing it. The list hears `WindowFocusChanged`.

A layer-shell surface on the overlay layer with exclusive keyboard interactivity works too, and other windows cannot take its focus. It needs a toolkit that makes such surfaces.

## Claims: keys while the window is closed

`claim_keys(claims, lasts)` asks for keys pressed on the TV. A press and a release of a claimed key comes to that connection as `Event::ClaimedKey { key, pressed }` and not to the focused window. A claim says over what it acts:

| `over` | Acts while the focus is on |
|---|---|
| `Apps(["mpv"])` | a window with one of these app ids, or on nothing |
| `Anything` | any window or layer surface, or on nothing |

A page needs the arrows, OK, and Back, so claim these over the player alone, and over anything only a key that no page uses:

| Key | `over` | Then |
|---|---|---|
| `Up`, `Down`, `Return`, digits | `Apps(["mpv"])` | opens the list; a browser page keeps them |
| `Menu`, `XF86AudioRaiseVolume` | `Anything` | acts over a page too |

- **The names** are xkb keysym names, exact or in any case. `wwn claim-keys NAME` prints each press of a key, to try a remote. The event gives the name as it was claimed.
- **The list itself** has an app id of its own, so claims over the player do not act while it is open. A key claimed over anything still comes as an event then, not as a key of the window.
- **Modifiers.** A claim acts only on a key pressed without Ctrl, Shift, Alt or Super.
- **Repeat.** A held key does not repeat: the client repeats on its own between the press and the release.
- **Order.** Claims come before the binds of niri's config, so a bind is what a key does while nobody claims it. A claim acts also while a window inhibits niri's shortcuts.
- **Never claimed:** modifiers, the VT switches and the power key. No claim acts on the lock screen, in the overview or in niri's own dialogs, the screenshot screen and the window switcher included.

## Who has a claim, and until when

Claims belong to the connection that made them, and each call replaces its earlier ones; an empty list lets go of all. A key goes to the focused window again:

- when `lasts` passes without another call (at most 60 s): a client that hangs loses its claims, so renew them every few seconds;
- when the connection ends: after a reconnect the client claims again;
- while the connection has no `events` stream open, or has 64 events unread.

Of several clients that claim one key, the last to come gets it, and the one before gets it again when those claims end. A renewal keeps its place. A release always goes where its press went; when that client is gone, nobody gets it. `claimed_keys()` lists every claim, `wwn claims` prints them.

Limits: 64 claims for each connection, 16 app ids for each claim, 128 bytes for each name.
