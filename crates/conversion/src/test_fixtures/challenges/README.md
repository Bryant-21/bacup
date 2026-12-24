`python_parity.json` holds 91 hand-authored input/output or input/error cases written for the original
challenge catalog unit suite before its native migration. The inputs are stand-in records, not dumps: placeholder
strings (`x` for the other-language name), invented editor IDs and counts, the CTDA shape the code decodes, and
FormIDs and editor IDs that only name the tables the code looks up. No record bytes or game text. The
Rust test `phase::challenges::tests::matches_python_semantic_fixtures` runs the
same cases for conditions, counts, stat filters, rewards, catalog construction,
reference failures, and parent/prerequisite pruning. Non-finite input numbers
use explicit `NaN` / `Infinity` strings and exercise rejection paths.

Condition-form cycle/depth/negation tests and native plugin lookup tests live
beside the fixture runner. Python tests now cover orchestration only.
