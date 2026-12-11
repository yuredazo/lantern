# Lantern

Lantern shares video frames between apps on one Windows PC without copying them off the GPU. A sender publishes frames under a name, and receivers in other processes open the same textures. It is inspired by Spout.

Frames are 8-bit RGBA, sRGB-encoded, with premultiplied alpha. The sender writes with Direct3D 12 and receivers read with Direct3D 11, and both must run on the same graphics card.

| Folder | What it holds |
| --- | --- |
| `lantern` | The Rust crate: `Sender`, `Receiver` and `senders()`. |
| `obs` | A source for OBS Studio 33 or later that shows one sender, with its transparency. |
| `scripts` | `install-obs.ps1`, which builds the OBS source and installs it. |

## Build and test

You need Rust; `rust-toolchain.toml` pins the version. From the repository root:

```powershell
./check.ps1
```

It runs rustfmt, clippy with warnings as errors, and the tests. The tests create Direct3D devices, so they need a graphics card.

## Install the OBS source

Close OBS, then run:

```powershell
./scripts/install-obs.ps1
```

It builds a release DLL and copies it to `C:\ProgramData\obs-studio\plugins\lantern\lantern.dll`. In OBS, add a **Lantern** source and choose a running sender from the **Sender** list, or type a sender's name before it starts.

## Use the crate

A sender works on the Direct3D 12 device and queue that draw its frames:

1. `Sender::new(name, &device, &queue)` claims the name. It fails with `Error::Taken` while another running sender has it.
2. `resize(width, height)` makes the shared textures. When it returns `true`, wrap `textures()` again in your renderer.
3. Each frame, `next_slot()` gives the texture to write, or `None` while that texture's last frame is still on the GPU. Write the frame into that texture, submit the work to the queue, then call `sent()`.

A receiver works on a Direct3D 11 device:

1. `Receiver::open(name, &device)` finds the sender. `lantern::senders()` lists the names of the running senders.
2. `frame()` returns the newest finished frame once. Copy from its texture on the device's immediate context before the next call.
3. When `frame()` returns `Error::NotFound`, the sender has stopped; open it again later.

## Licence

Lantern is licensed under either of the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE), at your option.

Lantern is made and published by Mikazuki Studio (MKZK), an independent studio owned by Mikazuki Yure.
