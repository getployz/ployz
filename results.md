# History and canvas re-reads, before and after

Main-thread CPU (Chrome `threadTicks`) and longest task for one 5 s re-read. Production builds of main at 6a624a4b11 with and without this change, one page per build, reads alternated. Chrome 151 headless, 24 cores, other work on the machine (load average 19 to 64). The Servers are faked in the page: 3 Servers, 2 copies a Service, 15 variables each. No run had a page error. A longest task of 0 means no task reached 50 ms.

"One changed": one copy's health changes on every read. "Staged": five Services hold a staged edit.

| CPU | Page | Services | Case | Runs a side | CPU before, ms | CPU after, ms | Ratio | Longest block before | after | WASM calls before → after | Card renders before → after |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 1x | canvas | 10 | nothing changed | 7 | 21.1 (17.4-27) | 4.2 (3.8-5.1) | 5.0x | 0 (0-0) | 0 (0-0) | 4 → 0 | 20 → 0 |
| 1x | canvas | 10 | one changed | 7 | 21.8 (15.2-37.1) | 10.9 (9.4-12.6) | 2.0x | 0 (0-0) | 0 (0-0) | 4 → 0 | 20 → 2 |
| 1x | canvas | 10 | staged, nothing changed | 7 | 27.4 (21.9-35.5) | 5.2 (3.9-6.2) | 5.3x | 0 (0-0) | 0 (0-54) | 4 → 0 | 20 → 0 |
| 1x | canvas | 10 | staged, one changed | 7 | 31.6 (25.7-33.1) | 16.2 (14.2-26.6) | 2.0x | 0 (0-65) | 0 (0-0) | not counted | not counted |
| 1x | canvas | 50 | nothing changed | 7 | 93.3 (65.8-110) | 9.6 (8-12.9) | 9.7x | 95 (64-144) | 0 (0-0) | 4 → 0 | 100 → 0 |
| 1x | canvas | 50 | one changed | 7 | 86.2 (71.2-107.9) | 19.8 (10.7-26.2) | 4.4x | 62 (54-314) | 0 (0-0) | 4 → 0 | 100 → 2 |
| 1x | canvas | 50 | staged, nothing changed | 7 | 104.2 (80.7-142.1) | 11.6 (9-28.4) | 9.0x | 152 (68-382) | 0 (0-0) | 4 → 0 | 100 → 0 |
| 1x | canvas | 50 | staged, one changed | 7 | 100.4 (67.3-106.6) | 32.8 (10.8-39.9) | 3.1x | 96 (58-140) | 0 (0-0) | 4 → 1 | 100 → 2 |
| 1x | canvas | 200 | nothing changed | 7 | 266.6 (223.7-341.5) | 27.9 (21.8-39.3) | 9.6x | 182 (157-267) | 0 (0-54) | 4 → 0 | 400 → 0 |
| 1x | canvas | 200 | one changed | 7 | 296.9 (220.1-328.2) | 44.3 (28.9-56.8) | 6.7x | 193 (134-288) | 0 (0-0) | 4 → 0 | 400 → 2 |
| 1x | canvas | 200 | staged, nothing changed | 7 | 307.1 (288.3-381.1) | 30.4 (24.3-34.2) | 10.1x | 260 (186-767) | 0 (0-0) | 4 → 0 | 400 → 0 |
| 1x | canvas | 200 | staged, one changed | 7 | 298.7 (241.8-333.7) | 67.9 (34.9-96.1) | 4.4x | 201 (171-362) | 52 (0-113) | not counted | not counted |
| 1x | history | 10 | nothing changed | 7 | 21.2 (16.3-47.7) | 4.4 (3-7.2) | 4.8x | 0 (0-0) | 0 (0-0) | 11 → 0 | - |
| 1x | history | 10 | one changed | 7 | 19.9 (16-27.2) | 5.7 (5.2-8.3) | 3.5x | 0 (0-0) | 0 (0-0) | 11 → 0 | - |
| 1x | history | 10 | staged, nothing changed | 7 | 22.4 (20.2-40.2) | 4.2 (3.5-4.6) | 5.3x | 0 (0-0) | 0 (0-0) | 11 → 0 | - |
| 1x | history | 10 | staged, one changed | 7 | 26.7 (23-40.6) | 11.3 (8.4-14.5) | 2.4x | 0 (0-51) | 0 (0-0) | not counted | - |
| 1x | history | 50 | nothing changed | 7 | 437 (396.9-483.5) | 13.5 (10.2-15.1) | 32.4x | 532 (411-727) | 0 (0-0) | 51 → 0 | - |
| 1x | history | 50 | one changed | 7 | 463.5 (421-544.3) | 28.5 (10-32.1) | 16.3x | 582 (451-1348) | 0 (0-145) | 51 → 0 | - |
| 1x | history | 50 | staged, nothing changed | 7 | 549.3 (432.2-578.1) | 12.3 (10.2-14.8) | 44.7x | 998 (554-3243) | 0 (0-0) | 51 → 0 | - |
| 1x | history | 50 | staged, one changed | 7 | 500.6 (447.1-556.7) | 33.5 (19.5-61.8) | 14.9x | 835 (526-2153) | 0 (0-135) | 51 → 1 | - |
| 1x | history | 200 | nothing changed | 5 | 7718.1 (7486.8-8190.6) | 42.6 (37.8-45) | 181.2x | 10007 (8555-11160) | 56 (0-121) | 201 → 0 | - |
| 1x | history | 200 | one changed | 5 | 8400.6 (7538-8730.7) | 47.1 (42.6-120.5) | 178.4x | 11402 (10562-13031) | 53 (50-133) | 201 → 0 | - |
| 1x | history | 200 | staged, nothing changed | 5 | 7676.3 (7069-8009.8) | 42.2 (29.8-44.8) | 181.9x | 10101 (8079-12451) | 0 (0-58) | 201 → 0 | - |
| 1x | history | 200 | staged, one changed | 5 | 6811.1 (6337.7-7402.7) | 55.5 (32.6-134.9) | 122.7x | 8402 (6532-9561) | 66 (0-194) | not counted | - |
| 6x | canvas | 10 | nothing changed | 5 | 230.4 (173.6-258.1) | 30.3 (20.9-53) | 7.6x | 119 (87-133) | 0 (0-66) | 4 → 0 | 20 → 0 |
| 6x | canvas | 10 | one changed | 5 | 227.3 (183.1-255.3) | 95.3 (34.7-139.5) | 2.4x | 151 (99-414) | 0 (0-63) | 4 → 0 | 20 → 2 |
| 6x | canvas | 50 | nothing changed | 5 | 570.2 (473.6-703.6) | 103.1 (69.5-160.7) | 5.5x | 419 (350-548) | 70 (0-143) | 4 → 0 | 100 → 0 |
| 6x | canvas | 50 | one changed | 5 | 547.6 (438.9-657.2) | 122.1 (48.2-135) | 4.5x | 306 (225-379) | 0 (0-60) | 4 → 0 | 100 → 2 |
| 6x | canvas | 200 | nothing changed | 5 | 1490.2 (1390.3-1970.6) | 160.2 (98.8-189.4) | 9.3x | 915 (864-1192) | 147 (68-150) | 4 → 0 | 400 → 0 |
| 6x | canvas | 200 | one changed | 5 | 1648.8 (1342.7-1942.9) | 151.8 (103.5-248.8) | 10.9x | 1002 (821-1096) | 78 (57-107) | 4 → 0 | 400 → 2 |
| 6x | history | 50 | nothing changed | 5 | 2320.5 (2200.4-2917.8) | 68.5 (45.9-81.8) | 33.9x | 2237 (2098-3089) | 0 (0-65) | 51 → 0 | - |
| 6x | history | 50 | one changed | 5 | 2457.4 (2244.4-2637.7) | 119.5 (41.5-189.1) | 20.6x | 2568 (2197-2626) | 64 (0-99) | 51 → 0 | - |

Counts come from separate runs, two or three reads a side, always the same.

Checked again on main at the PR's base (50 Services, staged edits, 3 reads a side, counters on, not under the bench lock): History 316 (301-348) → 11.4 (8.8-11.9) ms, canvas 68.5 (62-84) → 9.6 (7-26) ms, with the same counts.
