#!/usr/bin/env python3
import http.client
import json
import threading
import time
import unittest
from http.server import ThreadingHTTPServer

import fake_phone
from fake_phone import Phone, handler_for


class FakeControlsTest(unittest.TestCase):
    def setUp(self):
        self.phone = Phone([b"frame"], 30, "secret", "1.2.3")
        self.phone.streaming = True
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), handler_for(self.phone))
        self.server.stream_port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)

    def ask(self, method, target, body=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.server.server_address[1], timeout=10)
        raw = json.dumps(body).encode() if body is not None else None
        conn.request(method, target, raw, {"Authorization": "Bearer secret", "Content-Type": "application/json"})
        answer = conn.getresponse()
        data = json.loads(answer.read())
        conn.close()
        return data

    def control(self, **body):
        return self.ask("POST", "/v1/control", body)

    def state(self):
        return self.ask("GET", "/v1/state")

    def test_state_has_the_groups_revisions_origins_and_locks(self):
        state = self.state()
        self.assertEqual(state["revs"], {g: 0 for g in fake_phone.GROUPS})
        self.assertEqual(set(state["origin"].values()), {"computer"})
        self.assertEqual((state["locked"], state["wb_mode"], state["zoom_ratio"], state["phone_controls"]), ([], "auto", 1.0, True))

    def test_a_control_raises_its_groups_revision_and_exposure_sets_both_values(self):
        self.assertEqual(self.control(action="exposure", iso=400, shutter=8000000, rev=0), {"ok": True})
        state = self.state()
        self.assertEqual((state["auto"], state["iso"], state["shutter_ns"], state["revs"]["exposure"]), (False, 400, 8000000, 1))
        self.assertEqual(state["revs"]["wb"], 0)
        self.control(action="wb_kelvin", kelvin=4200, tint=-10)
        state = self.state()
        self.assertEqual((state["wb_mode"], state["wb_kelvin"], state["wb_tint"]), ("kelvin", 4200, -10))

    def test_a_stale_control_is_refused_only_after_the_phone_changed_the_group(self):
        self.phone.by_hand(wb_kelvin=(3800, 5))
        state = self.state()
        self.assertEqual((state["origin"]["wb"], state["revs"]["wb"], state["wb_kelvin"]), ("phone", 1, 3800))
        self.assertEqual(self.control(action="wb_kelvin", kelvin=5000, tint=0, rev=0), {"ok": False, "error": "stale", "group": "wb", "rev": 1})
        self.assertEqual(self.state()["wb_kelvin"], 3800)
        self.assertEqual(self.control(action="wb_kelvin", kelvin=5000, tint=0, rev=1), {"ok": True})
        # The computer's own change is never stale to itself, and a control with no rev always applies
        self.assertEqual(self.control(action="wb_auto", rev=0), {"ok": True})
        self.phone.by_hand(ae_comp=2)
        self.assertEqual(self.control(action="auto"), {"ok": True})

    def test_a_locked_group_refuses_and_the_others_still_work(self):
        self.phone.lock("zoom")
        self.assertEqual(self.control(action="zoom", ratio=2.0, crop=1.0, x=0.5, y=0.5), {"ok": False, "error": "locked", "group": "zoom"})
        self.assertEqual(self.state()["locked"], ["zoom"])
        self.assertEqual(self.control(action="iso", value=200), {"ok": True})
        self.phone.lock("zoom", False)
        self.assertEqual(self.control(action="zoom", ratio=2.0, crop=1.0, x=0.5, y=0.5), {"ok": True})
        self.assertEqual(self.state()["zoom_ratio"], 2.0)

    def test_desktop_only_controls_have_no_group(self):
        self.assertEqual(self.control(action="ois", value="0", rev=0), {"ok": True})
        self.assertEqual(self.state()["revs"], {g: 0 for g in fake_phone.GROUPS})

    def test_wb_hold_has_nothing_to_freeze_right_after_a_lens_switch(self):
        self.control(action="camera", id="ultra")
        ultra = self.state()["cameras"][-1]["id"]
        self.control(action="camera", id=ultra)
        self.assertEqual(self.control(action="wb_hold"), {"ok": False, "error": "no_measurement"})
        time.sleep(fake_phone.MEASURE_AFTER + 0.3)
        self.assertEqual(self.control(action="wb_hold"), {"ok": True})
        self.assertEqual(self.state()["wb_mode"], "hold")

    def test_changes_answers_at_once_when_anything_differs(self):
        started = time.monotonic()
        answer = self.ask("GET", "/v1/changes?revs=0,0,3,0,0&locks=")
        self.assertLess(time.monotonic() - started, 2)
        self.assertEqual(answer["revs"], {g: 0 for g in fake_phone.GROUPS})
        self.phone.lock("wb")
        started = time.monotonic()
        answer = self.ask("GET", "/v1/changes?revs=0,0,0,0,0&locks=")
        self.assertLess(time.monotonic() - started, 2)
        self.assertEqual(answer["locked"], ["wb"])
        self.phone.touch("lens", "phone")
        answer = self.ask("GET", "/v1/changes?revs=0,0,0,0,0&locks=wb")
        self.assertEqual((answer["revs"]["lens"], answer["origin"]["lens"]), (1, "phone"))

    def test_changes_holds_until_the_phone_changes_something(self):
        phone_moved = threading.Timer(0.4, self.phone.by_hand, kwargs={"zoom": (1.0, 2.5, 0.5, 0.5)})
        phone_moved.start()
        self.addCleanup(phone_moved.cancel)
        started = time.monotonic()
        answer = self.ask("GET", "/v1/changes?revs=0,0,0,0,0&locks=")
        waited = time.monotonic() - started
        self.assertEqual(answer["revs"], {"exposure": 0, "wb": 0, "focus": 0, "zoom": 1, "lens": 0})
        self.assertTrue(0.2 < waited < 5, waited)
        self.assertEqual(self.state()["zoom_crop"], 2.5)

    def test_changes_waits_out_its_time_with_nothing_new(self):
        fake_phone.CHANGES_WAIT = 0.5
        self.addCleanup(setattr, fake_phone, "CHANGES_WAIT", 20.0)
        started = time.monotonic()
        answer = self.ask("GET", "/v1/changes?revs=0,0,0,0,0&locks=")
        # Same revs asked for as the phone has: it holds, then answers with the same values
        self.assertGreaterEqual(time.monotonic() - started, 0.4)
        self.assertEqual(answer["revs"]["exposure"], 0)


if __name__ == "__main__":
    unittest.main()
