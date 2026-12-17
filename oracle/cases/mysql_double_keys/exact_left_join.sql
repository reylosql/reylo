select r.id from one o left join rates r ignore index (amount) on r.amount = 1.00000000000000000001 where o.id = 1
