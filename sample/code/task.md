`code/` is a copy of a project. Find one behavior its users rely on that no test covers, and add a test for it in `code/tests/`. Change nothing outside that folder, and add nothing if every such behavior is covered.

Run the tests with `make test` in `code/`, and check that yours fails when you break the behavior, then undo the break. If the test shows a bug, leave the code as it is and say so.

Answer with only a short pull request description: what the test covers and why it matters.
