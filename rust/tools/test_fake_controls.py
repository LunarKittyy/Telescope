#!/usr/bin/env python3
import http.client
import json
import threading
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from http.server import ThreadingHTTPServer
from unittest.mock import patch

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
        self.assertNotIn("locked", state)
        self.assertEqual((state["ae_lock"], state["awb_lock"], state["af_lock"]), (False, False, False))
        self.assertEqual((state["wb_mode"], state["zoom_ratio"], state["phone_controls"]), ("auto", 1.0, True))

    def test_a_control_raises_its_groups_revision_and_exposure_sets_both_values(self):
        self.assertEqual(self.control(action="exposure", iso=400, shutter=8000000), {"ok": True})
        state = self.state()
        self.assertEqual((state["auto"], state["iso"], state["shutter_ns"], state["revs"]["exposure"]), (False, 400, 8000000, 1))
        self.assertEqual(state["revs"]["wb"], 0)
        self.control(action="wb_kelvin", kelvin=4200, tint=-10)
        state = self.state()
        self.assertEqual((state["wb_mode"], state["wb_kelvin"], state["wb_tint"]), ("kelvin", 4200, -10))

    def test_the_computer_is_never_refused_even_after_the_phone_changed_the_group(self):
        self.phone.by_hand(wb_kelvin=(3800, 5))
        state = self.state()
        self.assertEqual((state["origin"]["wb"], state["revs"]["wb"], state["wb_kelvin"]), ("phone", 1, 3800))
        self.assertEqual(self.control(action="wb_kelvin", kelvin=5000, tint=0), {"ok": True})
        state = self.state()
        self.assertEqual((state["origin"]["wb"], state["revs"]["wb"], state["wb_kelvin"]), ("computer", 2, 5000))

    def test_the_camera_locks_are_set_reported_and_end_with_the_lens(self):
        self.assertEqual(self.control(action="ae_lock", value="1"), {"ok": True})
        self.assertEqual(self.control(action="awb_lock", value="1"), {"ok": True})
        self.assertEqual(self.control(action="af_lock", value="1"), {"ok": True})
        state = self.state()
        self.assertEqual((state["ae_lock"], state["awb_lock"], state["af_lock"]), (True, True, True))
        self.assertEqual((state["revs"]["exposure"], state["revs"]["wb"], state["revs"]["focus"]), (1, 1, 1))
        self.control(action="af_lock", value="0")
        self.assertFalse(self.state()["af_lock"])
        self.phone.by_hand(ae_lock=False)
        self.assertEqual((self.state()["origin"]["exposure"], self.state()["ae_lock"]), ("phone", False))
        self.control(action="camera", id=self.state()["cameras"][-1]["id"])
        state = self.state()
        self.assertEqual((state["ae_lock"], state["awb_lock"]), (False, False))

    def test_desktop_only_controls_have_no_group(self):
        self.assertEqual(self.control(action="ois", value="0"), {"ok": True})
        self.assertEqual(self.state()["revs"], {g: 0 for g in fake_phone.GROUPS})

    def test_wb_hold_has_nothing_to_freeze_right_after_a_lens_switch(self):
        self.control(action="camera", id="ultra")
        ultra = self.state()["cameras"][-1]["id"]
        self.control(action="camera", id=ultra)
        self.assertEqual(self.control(action="wb_hold"), {"ok": False, "error": "no_measurement"})
        time.sleep(fake_phone.MEASURE_AFTER + 0.3)
        self.assertEqual(self.control(action="wb_hold"), {"ok": True})
        self.assertEqual(self.state()["wb_mode"], "hold")

    def test_changes_answers_on_mismatch_wakes_on_edits_and_times_out_when_unchanged(self):
        poll = "/v1/changes?revs="
        started = time.monotonic()
        answer = self.ask("GET", poll + "0,0,3,0,0")
        self.assertLess(time.monotonic() - started, 2)
        self.assertEqual(answer["revs"], {g: 0 for g in fake_phone.GROUPS})
        self.assertNotIn("locked", answer)
        self.assertEqual(self.state()["orientation"], 0)

        self.phone.touch("lens", "phone")
        answer = self.ask("GET", poll + "0,0,0,0,0")
        self.assertEqual((answer["revs"]["lens"], answer["origin"]["lens"], answer["orientation"]), (1, "phone", 0))

        waiting = threading.Event()
        wait = self.phone.changed.wait

        def mark_wait(timeout):
            waiting.set()
            return wait(timeout)

        with patch.object(fake_phone, "CHANGES_WAIT", 3), patch.object(self.phone.changed, "wait", mark_wait):
            with ThreadPoolExecutor(max_workers=1) as pool:
                for query, edit in [
                    ("0,0,0,0,1", lambda: self.phone.by_hand(zoom=(1.0, 2.5, 0.5, 0.5))),
                    ("0,0,0,1,1&orientation=0", lambda: self.phone.hold(180)),
                ]:
                    with self.subTest(query=query):
                        waiting.clear()
                        pending = pool.submit(self.ask, "GET", poll + query)
                        self.assertTrue(waiting.wait(2))
                        self.assertFalse(pending.done())
                        edit()
                        answer = pending.result(timeout=2)
                        self.assertEqual(answer["revs"], {"exposure": 0, "wb": 0, "focus": 0, "zoom": 1, "lens": 1})
                        self.assertEqual(answer["origin"]["zoom"], "phone")
                        self.assertEqual(answer["orientation"], self.state()["orientation"])
        self.assertEqual(answer["orientation"], 180)
        self.assertEqual(self.state()["zoom_crop"], 2.5)

        with patch.object(fake_phone, "CHANGES_WAIT", 0.5):
            started = time.monotonic()
            unchanged = self.ask("GET", poll + "0,0,0,1,1&orientation=180")
        self.assertGreaterEqual(time.monotonic() - started, 0.4)
        self.assertEqual(unchanged, answer)


if __name__ == "__main__":
    unittest.main()
