select amount from (select distinct amount from receipts) q where amount = cast(1 as double)
