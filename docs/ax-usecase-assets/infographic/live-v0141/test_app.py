# SPDX-License-Identifier: GPL-3.0-or-later
import unittest
from app import summarize, TASKS

class WorkboardTests(unittest.TestCase):
    def test_status_counts(self):
        self.assertEqual(summarize(TASKS), {'todo': 2, 'doing': 2, 'done': 2, 'total': 6, 'completion': 33})

    def test_empty_board(self):
        self.assertEqual(summarize([])['completion'], 0)

    def test_unknown_status(self):
        with self.assertRaisesRegex(ValueError, 'unknown status'):
            summarize([{'id': 1, 'status': 'invalid'}])

    def test_duplicate_id(self):
        with self.assertRaisesRegex(ValueError, 'duplicate task id'):
            summarize([TASKS[0], TASKS[0]])

    def test_all_complete(self):
        self.assertEqual(summarize([{'id': 1, 'status': 'done'}])['completion'], 100)

    def test_input_is_unchanged(self):
        before = [dict(task) for task in TASKS]
        summarize(TASKS)
        self.assertEqual(TASKS, before)
