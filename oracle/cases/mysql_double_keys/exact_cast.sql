select amount from (select distinct amount from receipts) q where amount = cast('1' as decimal(30, 20))
