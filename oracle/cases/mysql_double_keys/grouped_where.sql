select amount, count(*) as n from receipts where amount = '1' + 0 group by amount
