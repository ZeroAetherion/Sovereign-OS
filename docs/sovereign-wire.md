# sovereign-wire: the compositor protocol, version 5

Copyright (c) 2026 Bobby "Zero" Spicer and The Sovereign OS Project Developers.
SPDX-License-Identifier: MPL-2.0

This is the byte-exact contract between `sovereign-compositor` and its clients,
written for a client implemented without `crates/sovereign-wire` (Sovereign
Wine's `winesovereign.drv`, in C, `docs/phase5-m2-sovereign-wine-spec.md`
section 8). Implement it from this document, never by porting the MPL-2.0 Rust.
`sovereign_wire::tests::the_document_matches_the_crate` reads this file: every
opcode, every fixed payload size, every layout and every constant in the tables
below is checked against the crate, so they cannot drift apart.

## 1. Transport

- An `AF_UNIX` `SOCK_STREAM` socket bound to the **abstract** name
  `sovereign/wire-1` (`sun_path[0] = 0`, then the 16 bytes `sovereign/wire-1`,
  no terminating NUL; address length `offsetof(sun_path) + 17`). There is no
  file, no environment variable and no capability kind for it: on Aetherion an
  abstract `connect` is checked by neither capabilities nor Landlock (ABI 3 has
  no socket scoping).
- A session has one compositor and it serves at most 8 clients; a ninth connection is closed
  at once.
- Every message is a header and a payload. The compositor reads the stream with
  non-blocking `recvmsg` and decodes whole messages from it; a client may split
  or join messages across `sendmsg` calls freely, with one rule for descriptors
  (section 5).
- A client that breaks any rule below gets `Error` and the connection is closed;
  its windows and popups close with it. After a decoding error the stream cannot
  be trusted: drop it.

## 2. Framing and encodings

| Bytes | Field |
|---|---|
| 0..2 | `op`: `u16`, little-endian |
| 2..4 | `len`: `u16`, little-endian, payload bytes, at most `MAX_PAYLOAD` |
| 4..4+len | the payload |

- Integers are little-endian: `u8`, `u16`, `u32`, `i32` (two's complement).
- `str` = a `u16` byte count n (n <= `MAX_TEXT`), then n bytes of UTF-8 (no NUL).
  A sender cuts a longer string at a character boundary.
- `bytes` = a `u16` byte count n (n <= `MAX_CHUNK`), then n raw bytes.
- `name:u16*{ ... }` = a `u16` count, then that many groups laid out as in the
  braces.
- A payload must be consumed exactly: a short payload, trailing bytes, an
  unknown opcode, a bad enum value or a set bit outside a flag mask is an error.
  Requests use opcodes `0x01..`, events `0x81..`: an event opcode sent to the
  compositor is unknown to it.
- The compositor buffers at most `MAX_BUFFERED` bytes of a client's unfinished
  messages, and at most 1 MiB of events a client has not read (then it closes
  the connection): read your socket.

## 3. Requests (client to compositor)

`size` is the payload size in bytes, `var` when it depends on the contents.

| op | name | size | layout | since |
|---|---|---|---|---|
| 0x01 | Hello | var | `version:u16 name:str` | 1 |
| 0x02 | Launcher | var | `entries:u16*{ id:u32 label:str }` | 1 |
| 0x03 | CreateWindow | var | `id:u32 width:u32 height:u32 title:str` | 1 |
| 0x04 | Attach | 16 | `id:u32 width:u32 height:u32 stride:u32` | 1 |
| 0x05 | Commit | var | `id:u32 serial:u32 damage:u16*{ x:u32 y:u32 w:u32 h:u32 }` | 1 |
| 0x06 | SetTitle | var | `id:u32 title:str` | 1 |
| 0x07 | Activate | 4 | `id:u32` | 1 |
| 0x08 | Destroy | 4 | `id:u32` | 1 |
| 0x09 | Resizable | 12 | `id:u32 min_width:u32 min_height:u32` | 3 |
| 0x0a | SetClipboard | var | `id:u32 total:u32 offset:u32 bytes:bytes` | 4 |
| 0x0b | RequestPaste | 8 | `id:u32 serial:u32` | 4 |
| 0x0c | CreatePopup | 25 | `id:u32 parent:u32 x:i32 y:i32 width:u32 height:u32 flags:u8` | 5 |

- **Hello** must be the first request, and only the first. `version` is the
  protocol the client speaks, `MIN_VERSION..=VERSION` (send 5); `name` is for
  logs (empty: `client N`). Answered with `Welcome`.
- **Launcher** replaces this client's Apps menu entries (at most
  `MAX_LAUNCHER`); choosing one sends `Launch { entry = id }`.
- **CreateWindow** makes window `id` (chosen by the client, unique among its
  open windows and popups; at most 16 of them together) with content
  `width` x `height` pixels (1 up to the screen's work area less the frame;
  all of a client's windows and popups together at most 4 screens of pixels).
  It shows nothing until its first `Commit`.
- **Attach** gives window or popup `id` its surface, a sealed memfd sent with
  this message (section 5). `width` x `height` must be exactly the window's
  current size or a size the compositor sent in a `Configure` not yet taken;
  `stride` is pixels per row in memory (`width <= stride <= 8192`). Attaching
  replaces the previous surface. A surface for a configured size is used from
  the next `Commit` on, which resizes the window.
- **Commit** copies the surface's pixels in `damage` (surface pixels; clipped to
  the surface) into the window. An empty list, more than `MAX_DAMAGE`
  rectangles, the first commit of a window and the first after a resize take
  the whole surface. Each commit is answered with `Done { id, serial }` once its
  pixels were copied: draw the next frame after that. A client that commits more
  than 4 screens of pixels before reading its `Done`s is disconnected.
- **SetTitle**, **Activate** (raise and focus, restoring it if minimized) and
  **Resizable** (it may be sized by the compositor, never below
  `min_width` x `min_height`) are for windows only. **Destroy** closes a window
  or popup; destroying either also removes the popups opened on it (each
  answered with `Dismissed`, section 6).
- A request naming a window or popup the compositor already closed is ignored
  (its `Closed` or `Dismissed` is on the way); `Attach`'s descriptor is dropped.

## 4. Events (compositor to client)

| op | name | size | layout | since |
|---|---|---|---|---|
| 0x81 | Welcome | 10 | `version:u16 width:u32 height:u32` | 1 |
| 0x82 | Launch | 4 | `entry:u32` | 1 |
| 0x83 | Focus | 5 | `id:u32 focused:u8` | 1 |
| 0x84 | Key | 12 | `id:u32 code:u16 state:u8 mods:u8 ch:u32` | 1 |
| 0x85 | Closed | 4 | `id:u32` | 1 |
| 0x86 | Done | 8 | `id:u32 serial:u32` | 1 |
| 0x87 | Error | var | `message:str` | 1 |
| 0x88 | Motion | 13 | `id:u32 x:u32 y:u32 buttons:u8` | 2 |
| 0x89 | Button | 14 | `id:u32 x:u32 y:u32 button:u8 pressed:u8` | 2 |
| 0x8a | Scroll | 14 | `id:u32 x:u32 y:u32 delta:i16` | 2 |
| 0x8b | Leave | 4 | `id:u32` | 2 |
| 0x8c | Configure | 16 | `id:u32 serial:u32 width:u32 height:u32` | 3 |
| 0x8d | Paste | var | `id:u32 serial:u32 total:u32 offset:u32 bytes:bytes` | 4 |
| 0x8e | Placed | 12 | `id:u32 x:i32 y:i32` | 5 |
| 0x8f | Dismissed | 4 | `id:u32` | 5 |

The compositor sends a client only the events of the version it said in
`Hello`; a version 4 client never sees `Placed` or `Dismissed`, and its
`CreatePopup` is a protocol error.

- **Welcome**: `version` is the client's own `Hello` version (the one this
  connection speaks); `width` x `height` the screen in pixels.
- **Focus**: window `id` gained (`focused` 1) or lost (0) the keyboard.
  Any other value is an error.
- **Key**: for the window with the keyboard, or the topmost `GRAB` popup (then
  `id` names it). `code` is a Linux input event code (`KEY_*` of
  `linux/input-event-codes.h`, e.g. 30 = `KEY_A`, 1 = `KEY_ESC`, 28 =
  `KEY_ENTER`). `state`: 0 released, 1 pressed, 2 repeated (the compositor's
  key repeat). `mods` (mask `mods::ALL`): 1 Shift, 2 Ctrl, 4 Alt, 8 Super
  (meta), 16 Caps Lock on. `ch` is the Unicode scalar the key types on a US
  layout with those modifiers, 0 for none (never a surrogate). The compositor
  keeps its own shortcuts (Super alone, Alt+Tab, Alt+F4, Super+arrows,
  Ctrl+Space, Ctrl+Alt+Backspace) and never sends them. A client sees no key
  event for a modifier alone.
- **Pointer** (`Motion`, `Button`, `Scroll`, `Leave`): for the window or
  non-`PASSIVE` popup whose content is under the pointer, `x`, `y` in that
  content's pixels (unsigned, top left = 0,0). A button pressed there holds the
  pointer for it until every button is up: motion and the release go to it,
  clamped to its content. `Motion` is coalesced (at most one per round);
  `buttons` = the buttons held, bit 1 left, 2 right, 4 middle
  (`BUTTONS_ALL`). `Button`: `button` 1 left, 2 right, 3 middle; `pressed` 1
  down, 0 up. `Scroll`: `delta` in wheel detents, positive away from the user.
  `Leave`: the pointer left the content (or the Apps menu took it). Pointer
  events carry no modifiers.
- **Closed**: the user closed window `id`; it is gone (its popups with it).
- **Done**: `Commit { id, serial }`'s pixels were taken.
- **Error**: why the client is being disconnected (a protocol error).
- **Configure** (`Resizable` windows only): the window's content should become
  `width` x `height` (maximize, snap, restore, an edge drag). Answer with an
  `Attach` of exactly that size and a `Commit`; until then the window keeps its
  old size. `serial` counts the window's configures. At most 8 are outstanding:
  the oldest is forgotten first. A burst may be answered with the last size
  only.
- **Paste**: chunks answering `RequestPaste` (section 7).
- **Placed** (version 5): where window or popup `id`'s top-left content pixel
  lies on the screen, sent when it is shown and whenever it moves.
- **Dismissed** (version 5): the compositor removed popup `id` (section 6),
  sent for it and for each popup above it. It is gone.

## 5. Surfaces and pixels

- A surface is a `memfd_create(.., MFD_CLOEXEC | MFD_ALLOW_SEALING)` of at least
  `stride * height * 4` bytes (at most 64 MiB; sides 1..=8192), mapped
  `MAP_SHARED` read-write **once** by its maker, then sealed with
  `F_ADD_SEALS(F_SEAL_SEAL | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_FUTURE_WRITE)`
  before the descriptor leaves the process. The compositor refuses anything
  else (a file, a pipe, a memfd missing one of those seals, too small): `Error`.
  It maps the surface read-only and copies the committed rows out; it never
  writes it.
- The descriptor travels as `SCM_RIGHTS` (exactly one) on the `sendmsg` that
  carries the `Attach` message's bytes. The compositor queues received
  descriptors in order and hands the next one to each `Attach` it decodes; an
  `Attach` without one, or more than 4 descriptors queued, is an error. Close
  your copy after sending only if you have no further use for it; the mapping
  stays valid.
- Pixels are 32-bit little-endian words, `0xAARRGGBB` (DRM's XRGB8888: byte 0
  blue, 1 green, 2 red, 3 ignored). Windows and popups are opaque: the
  compositor sets the top byte to 0xff. Row `y` starts at word `y * stride`.
- To draw a frame: write the pixels into the surface, `Commit` the changed
  rectangles, wait for `Done`, repeat. A client may keep two surfaces and
  `Attach` the other one before each commit; the compositor copies at commit
  time, so writing a surface after its `Done` is safe.

## 6. Popups (version 5)

`CreatePopup` opens a frameless surface for a menu, a drop-down list or a
tooltip at an exact position. `flags` (mask `popup::ALL`):

| bit | name | meaning |
|---|---|---|
| 1 | `GRAB` | a menu or drop-down list: takes the keyboard while it is the topmost one |
| 2 | `PASSIVE` | a tooltip: no pointer or key input; the pointer reaches what lies under it |
| 4 | `SCREEN` | `x`, `y` are screen pixels, not the parent's content pixels |

- `CreatePopup` from a client below version 5 is a protocol error, and so is
  `Resizable` below 3 and `SetClipboard`/`RequestPaste` below 4.
- `GRAB` with `PASSIVE` is a protocol error. Without either, an ordinary popup:
  pointer input, no keyboard.
- `parent` is one of the client's windows or popups, already shown (a commit
  done); otherwise a protocol error. `x`, `y` (signed) place the popup's top
  left in the parent's content, or on the screen with `SCREEN`. Its size is
  1 up to the work area. At most `MAX_POPUP_DEPTH` popups deep, counted from
  the window.
- Attach a surface of exactly its size and commit it, as for a window; it shows
  at its first commit, drawn right above its window, and moves with it. The
  compositor moves it only as far as it must to lie wholly in the work area
  (above the bar); `Placed` tells where it went.
- A `GRAB` popup on a window that does not have the keyboard (or while the Apps
  menu or the Quick Box is open), or on a parent the user already closed, is
  answered with `Dismissed` at once, not an error.
- Dismissed (with `Dismissed`): Escape while a `GRAB` popup is topmost; a press
  outside every grabbing popup (the press goes nowhere else); the Apps menu or
  Quick Box opening; the focus moving to another window; its window closing or
  minimizing; its parent being removed. A client's own `Destroy` of a window
  or popup removes the popups opened on it, each answered with `Dismissed`
  (the destroyed one itself is not).
- Pointer events inside a popup name the popup's `id`, in its content pixels; a
  press in a popup counts as a press in its window for the paste rule.
- Popups count against the client's 16 windows and its pixels; `SetTitle`,
  `Activate` and `Resizable` are for windows only.

## 7. The clipboard (version 4)

The compositor holds one UTF-8 text of at most `MAX_CLIPBOARD` bytes in RAM.

- **Set**: `SetClipboard` chunks naming the client's window that has the
  keyboard: chunk k has `offset` = k * `MAX_CHUNK` and the next `MAX_CHUNK`
  bytes (the last one shorter), every chunk the same `total`; offset 0 starts a
  text, and the text is complete when `offset + n == total`. One empty chunk
  (total 0) clears it. `offset + n > total` or `total > MAX_CLIPBOARD` is an
  error; chunks may split a UTF-8 character, the whole must be UTF-8.
- **Paste**: `RequestPaste { id, serial }` is answered with `Paste` chunks laid
  out the same way, each with that `serial`; `total` 0 = nothing (empty, or
  refused). The compositor answers a paste only for the window with the keyboard
  and only once per key or button press that reached it in the last 1000 ms;
  any other paste is answered empty.

## 8. Constants

| name | value |
|---|---|
| `VERSION` | 5 |
| `MIN_VERSION` | 2 |
| `SOCKET` | `sovereign/wire-1` |
| `HEADER` | 4 |
| `MAX_PAYLOAD` | 4096 |
| `MAX_TEXT` | 256 |
| `MAX_LAUNCHER` | 16 |
| `MAX_DAMAGE` | 32 |
| `MAX_BUFFERED` | 65536 |
| `MAX_CLIPBOARD` | 65536 |
| `MAX_CHUNK` | 4000 |
| `MAX_POPUP_DEPTH` | 8 |
| `popup::GRAB` | 1 |
| `popup::PASSIVE` | 2 |
| `popup::SCREEN` | 4 |
| `popup::ALL` | 7 |
| `mods::SHIFT` | 1 |
| `mods::CTRL` | 2 |
| `mods::ALT` | 4 |
| `mods::META` | 8 |
| `mods::CAPS` | 16 |
| `mods::ALL` | 31 |
| `BUTTONS_ALL` | 7 |

## 9. A first conversation

Illustrative bytes (hex; strings shown as text): the order of the events after
the first commit is not part of the contract.

```
C: 01 00 0a 00  05 00  06 00 "winedr"                       Hello v5, name "winedr"
S: 81 00 0a 00  05 00  00 0a 00 00  a0 05 00 00             Welcome v5, 2560x1440
C: 03 00 15 00  01 00 00 00  80 02 00 00  e0 01 00 00
                07 00 "Notepad"                             CreateWindow 1, 640x480
C: 04 00 10 00  01 00 00 00  80 02 00 00  e0 01 00 00
                80 02 00 00   + SCM_RIGHTS(memfd)           Attach 1, 640x480, stride 640
C: 05 00 0a 00  01 00 00 00  01 00 00 00  00 00             Commit 1, serial 1, whole
S: 8e 00 0c 00  01 00 00 00  ...                            Placed 1 at x,y
S: 83 00 05 00  01 00 00 00  01                             Focus 1 on
S: 86 00 08 00  01 00 00 00  01 00 00 00                    Done 1, serial 1
```
