select r.id from one o join rates r ignore index (amount) on r.amount = '1' + 0 where o.id = 1
