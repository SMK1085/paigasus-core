# SPDX-License-Identifier: Apache-2.0
"""Test 3, second part: one held call of 330 s with a comment each 10 s, alone on a new process.

In `d3_hold` the three calls of 330 s share the MCP session of the Strands process. When one
of them ends at the read limit, the session closes for all. This check has only one call, so
it shows if comments extend the limit on Strands. Run it on a stack that was started new.
"""

import sys

import d3_hold
import dlib

if __name__ == "__main__":
    job = d3_hold.start("strands-d", d3_hold.LONGEST, "progress")
    row = d3_hold.evaluate(job)
    after = d3_hold.start("strands-d", 0, "json")
    row["call_after_the_test_works"] = d3_hold.follow_up_works(after)
    dlib.verdict("d3b_keepalive", "strands-d", "pass" if row["passed"] else "fail",
                 f"a call of {d3_hold.LONGEST} s with a comment each 10 s, alone: passed = {row['passed']}", row)
    sys.exit(0 if row["passed"] else 1)
