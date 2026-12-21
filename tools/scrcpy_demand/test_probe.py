import unittest
from probe import Frame


class FreshnessTest(unittest.TestCase):
    def test_rejects_old_request_and_stale_or_future_pts(self):
        good = Frame(2.1, 8, 100, 180, 125)
        self.assertTrue(good.fresh(8, 90, 2, 2.45))
        for change in [dict(mode=7), dict(pts=99), dict(pts=181), dict(requested=0),
                       dict(ready=1.99), dict(ready=2.46), dict(produced=600_000)]:
            self.assertFalse(good._replace(**change).fresh(8, 90, 2, 2.45))
        self.assertFalse(good.fresh(8, 125, 2, 2.45))

    def test_timeout_suspends_and_never_returns_a_previous_frame(self):
        from unittest.mock import Mock
        from probe import Probe
        p = Probe.__new__(Probe)
        p.last_pts = 150
        p.rejected = 0
        p.send = Mock()
        p.receive = Mock(return_value=None)
        self.assertIsNone(p.request(4))
        self.assertEqual([call.args[0] for call in p.send.call_args_list], [4, 0])
        self.assertEqual(p.last_pts, 150)
