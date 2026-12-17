select amount from (select amount from receipts intersect select amount from receipts) q where amount = 1 + 0e0
