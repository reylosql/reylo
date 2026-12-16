select amount from (select amount from receipts except select amount from receipts where id < 0) q where amount = round('1', 2)
