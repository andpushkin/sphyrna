# The speed of every commit

Made by CI: [what this is](https://github.com/andpushkin/sphyrna/blob/main/docs/SPEED_HISTORY.md). The numbers of each test are in the `.csv` files, one for each month.

In percent of the speed that the same source has on that computer without sphyrna, as the geometric mean of all tests. In brackets, how much more or less **time** it takes than the commit before, measured by turns on the same computer. Only the brackets say what a commit did: the computers of GitHub differ from one run to the next.

| Commit | machine arm64, on arm64 | machine x86-64, on arm64 | program 32-bit SSE, on arm64 | program 32-bit x87, on arm64 | program x86-64-v1, on arm64 | program x86-64-v3, on arm64 | machine arm64, on x86-64 | machine x86-64, on x86-64 | Slower or failed |
|---|--:|--:|--:|--:|--:|--:|--:|--:|---|
| 2027-01-01 [`8a7c9ca1a`](https://github.com/andpushkin/sphyrna/commit/8a7c9ca1a525b1b33992bad576c34f8e893201d9) | 42 % (-0.5 %) | 37 % (-3.3 %) | 45 % (+0.0 %) | 12 % (+0.1 %) | 74 % (-0.9 %) | 80 % (+0.0 %) | 57 % (+0.4 %) | 131 % (-0.2 %) |  |
