# Mirroring modes, codecs, other TVs

The ways luchd shows this screen, what it encodes with, and the TVs it reaches besides Luch's own receiver.

## Mirroring modes

| Mode | How | Sender latency |
|------|-----|----------------|
| `fast` | whole primary monitor from KMS scanout, cursor composited, EGL → NV12 → VA-API (AV1, HEVC or H.264) or software H.264 | ≈ 5–6 ms with VA-API |
| `monitor` | screencast portal (PipeWire, DMA-BUF, zero copy) | ≈ 15–25 ms |
| `window` | one window through the portal | as `monitor` |
| `virtual` | extend the desktop: GNOME creates a monitor at the receiver’s display resolution, to the right | as `monitor` |

On X11 desktops whose portal has no screen sharing (Cinnamon, MATE, Xfce, i3), `monitor` and `window` are recorded
from the X server itself (`ximagesrc`, frames in memory, then the same encoders); Luch's window and `luchctl` ask
which monitor or window, as there is no dialog (`luchctl screens`, [dbus.md](dbus.md) `Screens`).

**Codecs.** The picture goes as AV1 where both ends have it in hardware and the receiver decodes it about as fast as
the others (its own benchmark: within 1 ms, no worse stutters), else HEVC, else H.264: AV1 carries the same picture in
the least data. luchd finds what the GPU encodes by opening each encoder once: AV1 on Intel Arc and Core Ultra
(Meteor Lake and later) with `iHD`, and on AMD RDNA 3 and later with `radeonsi`, through FFmpeg's `av1_vaapi`. `fast`
encodes all three; the portal modes AV1 and H.264. Without VA-API, `fast` automatically falls back to software H.264
through `libx264` or `libopenh264`. In a group the picture takes the best codec every TV that shows it decodes well.
`SetCodec` (D-Bus) forces one per receiver.

Sound (Opus, 5 ms frames) is captured from the default output in every mode ([audio.md](audio.md):
the capture, the receivers' playout and the test that proves it plays without a crackle). Any browser with WebCodecs
(including compatible TV browsers) is also a receiver: open the HTTPS `WebUrl` the daemon serves
(see [dbus.md](dbus.md)), accept the local certificate and press Watch — handy where no Android receiver
can be installed. Certificate trust support depends on the TV browser. Videos, sounds and photos can also be *cast*:
the receiver plays them itself in their own quality, like Chromecast (see [usage.md](usage.md), **Casting**). TVs without the Luch app (a hotel
TV) are in the same list and play cast media too: Chromecasts and Google TVs over Google Cast, other smart TVs over
DLNA; luchd picks the best way by itself ([other-tvs.md](other-tvs.md)). A TV with Google Cast also mirrors the screen, as
Chrome's tab casting does (Cast Streaming, about 100 ms plus the TV's own delay; `luchctl delay` tries less). Miracast
TVs and adapters mirror the screen too ([miracast.md](miracast.md)): over Wi-Fi Direct, as most TVs do it (Samsung, LG; found
with `luchctl find miracast`, the TV asks "Allow?" the first time), or over the network (MS-MICE: Windows' Wireless
Display, some TVs and adapters). AirPlay speakers, TVs, Apple TVs and Macs are listed too and play this computer's
sound (`luchctl mirror <r> audio`), alone or several in step; an Apple TV or an AirPlay 2 TV (LG, Samsung, Sony,
Vizio) also shows this screen (`luchctl mirror <r>`) and plays cast videos and links; devices that mirror only with
Apple's FairPlay are told so ([airplay.md](airplay.md)). A TV with DLNA alone shows the screen too, as a live video
several seconds late, the last way luchd takes (for slides, not for a mouse: [other-tvs.md](other-tvs.md)). Presenting with a presenter view: [presenting.md](presenting.md).

**Control from the receiver.** A tablet or phone running the receiver can drive this desktop: real multitouch
where you see it, or a touchpad mode. A stylus works with pressure where uinput is allowed. A keyboard, mouse or
gamepad plugged into the TV goes to the computer. The computer asks first ("May Living room TV control this
computer?"). Input goes through the RemoteDesktop portal, combined with the screencast so one dialog approves both;
X11 desktops through XTest; gamepads, the stylus and desktops without that portal (niri, wlroots) use uinput. See
[input.md](input.md).
