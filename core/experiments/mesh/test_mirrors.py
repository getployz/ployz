import unittest

from check_mirrors import check


class MirrorMigration(unittest.TestCase):
    def setUp(self):
        self.writer = dict(home="fd00::1", writers=["data"], slots=[],
                           holds=[["data", "9", "b"], ["data", "9", "b"]])
        self.mirror = dict(home="fd00::2", writers=[], holds=[],
                           slots=[["data", "9", "fd00::1", True]])
        self.roster = {"a": self.writer, "b": self.mirror}

    def test_two_held_snapshots_need_only_one_slot(self):
        self.assertEqual(check(self.roster), 1)

    def test_a_replacement_has_not_yet_been_paired(self):
        self.mirror["slots"][0][1] = "10"
        with self.assertRaises(ValueError):
            check(self.roster)

    def test_an_old_unmanaged_copy_cannot_be_adopted(self):
        self.mirror["slots"][0][3] = False
        with self.assertRaises(ValueError):
            check(self.roster)

    def test_silence_is_not_absence(self):
        for present in self.roster:
            with self.subTest(present=present), self.assertRaises(ValueError):
                check({present: self.roster[present]})

    def test_a_second_writer_prevents_cutover(self):
        self.mirror["writers"].append("data")
        with self.assertRaises(ValueError):
            check(self.roster)
