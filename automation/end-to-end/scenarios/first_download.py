"""The download for the effects that find people, the first time: no network, cut off halfway, asked for twice at once and slow while the camera streams. Needs --vision"""

import json

import test_cameras
from release import Release


def run(rig):
    pack, desktop = rig.args.vision, rig.desktop
    if not pack:
        rig.notes.append("not run, it needs --vision")
        return
    release, cameras = Release(rig.lab.folder, [pack.resolve()]), test_cameras.TestCameras()
    desktop.env.update(release.env)
    folder = desktop.profile / "vision"
    left = lambda: sorted(f.name for f in folder.iterdir()) if folder.exists() else []
    says = lambda what: rig.wait(f"'{what}' on the card", lambda: what in desktop.texts(), 20)
    try:
        desktop.fresh(cable=False)
        desktop.quit()
        path = desktop.profile / "telescope_config.json"
        plugins = {"network_stream": {"streams": [{"id": "network:1", "protocol": "http", "address": f"http://127.0.0.1:{test_cameras.PORT}/person"}]},
                   "connection": {"selected_phone": "network:1"}, "onboarding": {"streamed": True, "picked": True}}
        path.write_text(json.dumps({"version": 3, "plugins": {"on": ["privacy_blur", "framing", "network_stream"]}, "selected_device": "network:1", "plugin_configs": plugins}))
        desktop.start()
        # Every card in reach. KWin moves the window back now and then
        tall = lambda: rig.lab.size_window("Telescope (dev)", 1500, 3000, 900) or rig.pause(0.5)
        tall()
        desktop.action("privacy_blur.auto", mode="on")
        says("Download required")
        desktop.click("Download")
        says("Download failed")
        release.open(cut=0.5)
        desktop.click("Download")
        rig.wait("The cut off download", lambda: len(release.asked) == 1, 10)
        rig.pause(1)
        says("Download failed")
        if left():
            raise rig.failed(f"a cut off download left {left()}")
        # Two cards ask for the same thing
        desktop.action("framing.on", mode="on")
        desktop.action("streaming.start_stop", mode="start")
        rig.wait("Two Download buttons", lambda: tall() or sum(name == "Download" for role, name, _ in desktop.nodes() if role == "button") == 2, 10)
        release.open(speed=6e6)
        for button in [node for role, name, node in desktop.nodes() if role == "button" and name == "Download"]:
            button.do_action(0)
        rig.wait("How far the download is", lambda: desktop.find("Downloading… "), 10)
        shown = lambda: [test_cameras.wall_seen(data, w, h) for _, (w, h, _, _), data in rig.camera.since(rig.now() - 1)]
        rig.wait("The camera's picture during the download", lambda: len(shown()) > 10 and min(shown()) > 0.002, 10)
        rig.wait("The end of the download", lambda: (folder / pack.stem.rsplit("-", 1)[1] / ".verified").exists(), 30)
        rig.wait("The cards without a word about a download", lambda: not desktop.find("Download"), 10)
        if len(release.asked) != 2 or len(left()) != 1:
            raise rig.failed(f"{len(release.asked) - 1} downloads for two cards, and {left()} is there")
        # And it works right away
        cameras.people = 2
        rig.wait("Privacy blur hiding two people", lambda: shown() and max(shown()) < 0.002, 10)
    finally:
        cameras.close()
        release.close()
