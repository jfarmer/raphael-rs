# Choose the repairs first

Question: how much of the gap between the true quality and the bound of the initial state closes if
the bound knows which repairs the macro uses?

Prediction, before the first run: about 40% (median) on the 17 crafts from the proposal, whose limit
is 61%, and at least 25% on 634,65 and 634,60. On the five adversarial crafts, exact specialist
actions close more of the gap than the repairs do.

Stop if less than a quarter of the gap closes on 634,65 and 634,60.

Result of the first run (22 crafts, exact table at 1 CP, eight prices): 24% on 634,60 and 39% on
634,65, of which 22% comes from the finer table alone. The median of all crafts is about 20%.
One extra price closes a median of 10%.

Second question: how many of the labels that Tropical expands above the best quality would the bound
remove? Prediction: the exact table alone removes most of what stock's bound removes on the five
adversarial crafts, and the repairs remove another 20 to 40% of the rest on all ten crafts.

Result of the second run (one of 64 labels): the prediction was wrong. A price of 75% of the cheapest
repair together with 125% removes far more than either does alone, although 75% alone is poor: a set of
repairs leaves either little CP or little durability. The gap at the initial state does not predict
the labels removed. On the five adversarial crafts the exact table alone removes most of them.

Third question: is a search with these bounds faster, counting the lookups and the extra fills?
`modes.sh` times today's table, a full exact table, the two repair tables, both, and the repair
tables with at most 1 GiB each. Prediction: the crafts above 3 s are at least twice as fast, and the
crafts below 1 s are slower by the time to fill two tables.

Result of the third run: all answers match. The finer table alone is faster than the repair tables on
every craft except 770,25. The prediction was wrong for the crafts between 3 and 10 s.

Fourth question: do the tables repeat enough to store them in less memory and still look up a cell in
constant time? Prediction: runs of equal cells in a row save about half on the large tables.

# Compress the exact table

Fourth run: 80 to 91% of the cells of the large tables equal the cell one layer lower.

`contour/bound/compressed.rs` groups 64 layers. Each cell of a group has 64 bits for the layers where its
value changes, and the position of its first value. The table is compressed while it is filled.

Predictions: the tables of the five slow crafts take 0.8 to 1.3 GiB. The answers and label counts equal those of
the full table. The fill takes 20 to 50% longer. The rest of the solve takes 10 to 30% longer than with the full table,
and all five stay at least three times as fast as today.

Stop if the slower lookups cost more than the better bound saves, or if the peak memory cannot fit the web build.

Fifth run: the table of the five slow crafts takes 0.9 to 1.3 GiB, and they take 13 to 39 s instead of 65 to 200 s. The
fill takes 23 to 48% longer than without compression. The rest of the solve is faster, not slower as predicted.
Built from the start, the table makes 681,50 take 7 s instead of 2.5 s.

# Build the compressed table once it is due

Contour starts with today's table. Once its expanded labels have cost as much as filling the exact table would
(`UPDATES_PER_LABEL`, as in Horizon), it builds the exact table and starts again from the initial state. It keeps the best
macro, and it does not search the qualities again that earlier passes have exhausted.

Predictions: 681,50, 788,70 and all crafts below 2 s never build the table and take as long as today. The five slow crafts take
5 to 12 s longer than with the table from the start. No random craft takes more than about twice as long as today. All answers
are the same. The peak memory of the slow crafts is about 0.5 GiB higher than with the table from the start, because
today's table stays in memory.
