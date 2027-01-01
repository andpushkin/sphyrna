# The speed of every commit

Made by CI: [what this is](https://github.com/andpushkin/sphyrna/blob/main/docs/SPEED_HISTORY.md). The numbers of each test are in the `.csv` files, one for each month.

In percent of the speed that the same source has on that computer without sphyrna, as the geometric mean of all tests. In brackets, how much more or less **time** it takes than the commit before, measured by turns on the same computer. Only the brackets say what a commit did: the computers of GitHub differ from one run to the next.

| Commit | machine arm64, on arm64 | machine x86-64, on arm64 | program 32-bit SSE, on arm64 | program 32-bit x87, on arm64 | program x86-64-v1, on arm64 | program x86-64-v3, on arm64 | machine arm64, on x86-64 | machine x86-64, on x86-64 | Slower or failed |
|---|--:|--:|--:|--:|--:|--:|--:|--:|---|
| 2027-01-01 [`8a7c9ca1a`](https://github.com/andpushkin/sphyrna/commit/8a7c9ca1a525b1b33992bad576c34f8e893201d9) | 42 % (-0.5 %) | 37 % (-3.3 %) | 45 % (+0.0 %) | 12 % (+0.1 %) | 74 % (-0.9 %) | 80 % (+0.0 %) | 57 % (+0.4 %) | 131 % (-0.2 %) |  |
| 2027-01-01 [`88160209d`](https://github.com/andpushkin/sphyrna/commit/88160209d2eabf30cfd6339c374c08d0c0bdfb77) | 43 % (-0.2 %) | 37 % (-0.2 %) | 50 % (-0.2 %) | 14 % (+1.4 %) | 71 % (-0.0 %) | 79 % (+0.0 %) | 68 % (+0.3 %) | 139 % (-0.1 %) |  |
| 2027-01-01 [`1d0100074`](https://github.com/andpushkin/sphyrna/commit/1d010007480585c151b49a365aa416a847f7717a) | 43 % (-0.2 %) | 36 % (-0.3 %) | 45 % (-0.3 %) | 12 % (-0.1 %) | 74 % (+0.6 %) | 80 % (-0.0 %) | 48 % (+1.1 %) | 104 % (-0.0 %) |  |
| 2027-01-01 [`ca7a3b197`](https://github.com/andpushkin/sphyrna/commit/ca7a3b19747488788f9e489787eec51b7f1006a5) | 43 % (+0.2 %) | 36 % (+1.0 %) | 49 % (+0.1 %) | 14 % (-1.5 %) | 71 % (-15.4 %) | 78 % (-18.6 %) | 57 % (+0.6 %) | 132 % (+0.2 %) | calls (machine arm64, x86-64) |
| 2027-01-01 [`290fbbadd`](https://github.com/andpushkin/sphyrna/commit/290fbbadd9eadb1c660bb1aec8850baad4a20637) | 43 % (-0.1 %) | 37 % (+0.1 %) | 49 % (-0.2 %) | 14 % (+0.1 %) | 59 % (+0.1 %) | 65 % (+0.1 %) |  |  |  |
| 2027-01-01 [`8bc29c1c3`](https://github.com/andpushkin/sphyrna/commit/8bc29c1c3de7bbb4311eb8e643ae0efb13fcc449) | 42 % (+0.1 %) | 35 % (+0.7 %) | 42 % (-0.1 %) | 12 % (-0.1 %) | 63 % (+0.0 %) | 65 % (+0.3 %) |  |  |  |
| 2027-01-01 [`4bc9aa39b`](https://github.com/andpushkin/sphyrna/commit/4bc9aa39b58410db1a1f55e90e3d77485019fdd8) | 44 % (+1.4 %) | 37 % (+0.4 %) | 42 % (-0.0 %) | 12 % (-58.3 %) | 63 % (-0.2 %) | 65 % (-0.2 %) | 71 % (-3.1 %) | 142 % (-0.4 %) | new_code (machine x86-64, arm64) |
| 2027-01-01 [`1f7c9e2d0`](https://github.com/andpushkin/sphyrna/commit/1f7c9e2d0a1631777dc709ae69e09b8c58e8cded) | 43 % (-0.3 %) | 36 % (+0.7 %) | 42 % (-0.0 %) | 5 % (-0.5 %) | 63 % (-0.0 %) | 65 % (-0.1 %) | 58 % (-1.7 %) | 131 % (+0.6 %) |  |
| 2027-01-01 [`6460597e3`](https://github.com/andpushkin/sphyrna/commit/6460597e31453d8a622bcd84e973a07b38114c93) | 43 % (-0.0 %) | 37 % (+0.0 %) | 42 % (+0.4 %) | 5 % (+0.2 %) | 63 % (-0.0 %) | 65 % (+0.2 %) | 48 % (+0.5 %) | 105 % (-0.2 %) |  |
| 2027-01-01 [`2f290be07`](https://github.com/andpushkin/sphyrna/commit/2f290be07118be6b6ac12d6f4eec61d43642f71c) | 42 % (+0.2 %) | 36 % (+0.3 %) | 42 % () | 5 % () | 63 % (+0.1 %) | 65 % (+0.1 %) | 48 % (-0.3 %) | 107 % (+0.2 %) |  |
| 2027-01-01 [`ebd938e30`](https://github.com/andpushkin/sphyrna/commit/ebd938e30a94d3a932c9741bb5b88b75c9b46a57) | 44 % (+0.2 %) | 36 % (+0.8 %) |  |  | 62 % (+0.4 %) | 65 % (-0.2 %) | 48 % (+0.3 %) | 105 % (-0.2 %) |  |
| 2027-01-01 [`2e4ef3040`](https://github.com/andpushkin/sphyrna/commit/2e4ef30405153705cffe82c0229df17bcff8b15c) | 42 % (+0.4 %) | 36 % (-0.4 %) |  |  | 63 % (-0.0 %) | 65 % (-0.3 %) | 48 % (-0.3 %) | 105 % (-0.4 %) |  |
| 2027-01-01 [`5b3a1aa5a`](https://github.com/andpushkin/sphyrna/commit/5b3a1aa5a8901dcf316c43f4b2051e8e6a5ee602) | 44 % (+0.7 %) | 37 % (+0.3 %) |  |  | 63 % (+0.0 %) | 65 % (+0.1 %) | 52 % (+0.1 %) | 106 % (+0.4 %) |  |
| 2027-01-01 [`ce009da8d`](https://github.com/andpushkin/sphyrna/commit/ce009da8dc7c0a39b2948df530fba2dd6c7ae7c3) | 42 % (+0.2 %) | 36 % (+0.5 %) |  |  | 63 % (-0.0 %) | 65 % (-0.0 %) | 67 % (+1.1 %) | 137 % (+0.9 %) |  |
| 2027-01-01 [`8d332ed73`](https://github.com/andpushkin/sphyrna/commit/8d332ed7366ef9f04872abb8645377d1a83bb177) | 42 % (-0.1 %) | 36 % (+0.2 %) |  |  | 63 % (-0.0 %) | 65 % (-0.1 %) | 51 % (-0.7 %) | 109 % (-0.5 %) |  |
| 2027-01-01 [`72f27def5`](https://github.com/andpushkin/sphyrna/commit/72f27def54b4622da1cffbd1ac5e894421dfb371) | 42 % (-0.3 %) | 37 % (-1.0 %) |  |  | 63 % (-0.1 %) | 65 % (+0.2 %) | 69 % (+3.8 %) | 140 % (-0.1 %) |  |
| 2027-01-01 [`1ae7be901`](https://github.com/andpushkin/sphyrna/commit/1ae7be9010d2079663217068862909c94523e425) | 43 % (+0.1 %) | 37 % (+0.2 %) |  |  | 63 % (+0.1 %) | 65 % (-0.1 %) | 58 % (-0.9 %) | 131 % (-0.1 %) |  |
| 2027-01-01 [`c038bfa37`](https://github.com/andpushkin/sphyrna/commit/c038bfa373ef07a5ad8271dd080d62a3ffd46867) | 34 % () | 36 % (+0.7 %) |  |  | 63 % (+0.1 %) | 65 % (+0.1 %) | 66 % (-0.1 %) | 138 % (-0.1 %) |  |
| 2027-01-01 [`9c3c42586`](https://github.com/andpushkin/sphyrna/commit/9c3c4258690096f1faca26ca4ed2dfe46b9ecc17) | 43 % (-5.2 %) | 39 % (-0.3 %) |  |  | 59 % (+0.6 %) | 65 % (-0.0 %) | 47 % (+0.1 %) | 106 % (-0.1 %) |  |
| 2027-01-01 [`84e05672a`](https://github.com/andpushkin/sphyrna/commit/84e05672a273f7ac574c33b9468507016639b952) | 39 % (-13.7 %) | 36 % (+0.3 %) |  |  | 63 % (+0.0 %) | 65 % (-0.0 %) | 67 % (-1.6 %) | 137 % (+0.0 %) |  |
| 2027-01-01 [`7d6b82c08`](https://github.com/andpushkin/sphyrna/commit/7d6b82c0847dcdc892aa4811e71311f697e037e6) | 43 % (-0.3 %) | 37 % (+0.4 %) |  |  | 63 % (-0.0 %) | 65 % (+0.2 %) | 48 % (+0.7 %) | 105 % (+0.0 %) |  |
| 2027-01-01 [`5de7a9584`](https://github.com/andpushkin/sphyrna/commit/5de7a95847a93bf5cb830f6cce575b63378fdcbd) | 42 % (-0.1 %) | 37 % (-0.0 %) |  |  | 63 % (-0.0 %) | 65 % (-0.2 %) | 65 % (+0.2 %) | 138 % (-0.0 %) |  |
| 2027-01-01 [`cb974c767`](https://github.com/andpushkin/sphyrna/commit/cb974c7679b7f84f01797512924ce8f700d42fd9) |  | 38 % (-0.6 %) |  |  | 63 % (+0.0 %) | 65 % (+0.0 %) | 48 % (+0.1 %) | 104 % (+1.0 %) |  |
