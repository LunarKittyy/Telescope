<!-- covers: rust/crates/streams/src/network/camera.rs rust/crates/streams/src/network/camera_api.rs docs/development/pretend_camera.py; checked: 6096f3817 -->
# The camera API

Any device that sends video can let Telescope control its camera. It needs one web address and two requests, which even a small ESP32 board can manage.

You can try it with [`pretend_camera.py`](pretend_camera.py), which only needs Python. The first part of it is the API alone. Copy that to start your own.

## Read the camera

`GET /telescope/camera`

```json
{
  "telescope": 1,
  "name": "Desk camera",
  "video": "/stream",
  "controls": {
    "zoom":         { "value": 1.0, "min": 1.0, "max": 4.0 },
    "torch":        { "value": false },
    "exposureMode": { "value": "manual", "options": ["continuous", "manual"] },
    "exposureTime": { "value": 0.01, "min": 0.0001, "max": 0.033 },
    "aperture":     { "value": 2.8, "options": [1.8, 2.8, 4, 5.6, 8] },
    "nightLight":   { "value": 40, "min": 0, "max": 100, "unit": "%", "label": "Night light" }
  }
}
```

## Change something

`POST /telescope/camera`

```json
{ "zoom": 2.0, "torch": true }
```

The answer is the same document as above with the values the camera has now. If the zoom only went to 1.9, it answers 1.9.

That's the whole API. With curl:

```sh
curl http://192.168.1.50/telescope/camera
curl http://192.168.1.50/telescope/camera -d '{"zoom": 2}'
```

## How a control looks in Telescope

It follows from the value. There's no type to fill in.

| The control has | Telescope shows |
|---|---|
| `options` | a list to pick from |
| `true` or `false` | a switch |
| `min` and `max` | a slider |
| only a `value` | the value as text, nothing to change |

A control can also have these:

| Optional | What it does |
|---|---|
| `label` | the name people see. Without it they see the control's own name |
| `unit` | shown after the value |
| `step` | how far a slider moves at a time. Without it Telescope divides the range into 100 to 1000 steps |
| `"disabled": true` | can't be used right now, like the shutter while exposure is automatic |

## Known names

These get their usual place on the Camera card. The names come from the web's own camera standard (W3C Image Capture).

| Name | What it is |
|---|---|
| `zoom` | 1 is the full picture |
| `torch` | the light |
| `exposureMode` | `continuous` (automatic) or `manual`, for `exposureTime` and `iso` |
| `exposureTime` | the shutter, in seconds unless `unit` says `ms` or `us` (the web standard counts in 100 µs) |
| `iso` | |
| `exposureCompensation` | brightness in EV |
| `whiteBalanceMode` | `continuous` or `manual`, for `colorTemperature` |
| `colorTemperature` | in kelvin |
| `focusMode` | `continuous` or `manual`, for `focusDistance` |
| `focusDistance` | in metres |
| `aperture` | the f-number. It isn't in the web standard |
| `brightness`, `contrast`, `saturation`, `sharpness` | shown below the others |
| `pan`, `tilt` | in degrees, shown below the others (the web standard counts in arc seconds) |

A mode and its values belong together. `exposureTime` without an `exposureMode` still works, but it's shown below the others.

Any other name works too and is shown there with its label. A camera with several picture sizes can have a `resolution` control with its sizes as `options`, for example.

## Video

`video` is a path on the camera, or a full address if it has another port or uses RTSP:

- MJPEG over HTTP, like `/stream` or `http://192.168.1.50:81/stream`
- RTSP with H.264, like `rtsp://192.168.1.50:8554/live`

It has to be on the camera itself. Telescope doesn't open a video address on another device or follow a redirect, since a device on your network could otherwise make your computer send requests to other devices and programs.

## Being found

Announce `_telescope-camera._tcp` over mDNS with the port of the API and the camera shows up in **Add a source** with the name you announce. Without that, people choose **Network stream**, **HTTP** and enter its address. `192.168.1.50` is enough.

## With a key

A camera can ask for a key. Every request then has it, the video too when it's HTTP:

```
Authorization: Bearer the-key
```

Without the right key the camera answers `401` and the Camera card shows a field for it. The key is saved with the camera's address and isn't sent to another one. If the camera moves to a new address, the key has to be entered again.

On plain HTTP other people on the network can read the key and the video. Use HTTPS on a network you share. The video then has to be HTTPS or RTSP. Without a key, any device on the network can change the camera.

## Rules that keep it working

- Leave out what the camera can't do. No control has to exist and a camera without `controls` is still a camera.
- Skip names you don't know in a request. Telescope does the same with fields it doesn't know.
- A value the camera can't have becomes the nearest one that works. Don't answer with an error.
- When a mode goes to `manual`, keep the values automatic had. The picture then doesn't jump.
- Answer `403` to a `POST` that has an `Origin` header. Browsers send it and Telescope and curl don't, which stops web pages you visit from changing the camera. If the camera has a page of its own for this, accept that page's address.
- Don't change anything on a `GET`. A web page can send one without `Origin`.
- Don't check the request's `Content-Type`.
- If something is wrong, answer with an error status and `{"error": "what was wrong"}`. Telescope shows up to 64 characters of it.
- Answer within 5 seconds. Telescope reads the camera every 3 seconds to pick up changes made on it.
- Telescope reads at most 64 KB, 64 controls and 64 options for each. Names, labels and options can have up to 64 characters.
- `"telescope": 1` only changes when old versions of Telescope would stop working. New optional fields don't change it.
