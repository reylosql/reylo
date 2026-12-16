select amount from (select amount from receipts group by amount) q where amount = abs('1')
