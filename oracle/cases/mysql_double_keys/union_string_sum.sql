select amount from (select amount from receipts union select amount from receipts where id < 0) q where amount = '1' + 0
