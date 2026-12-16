select r.id from one o left join rates r ignore index (amount) on r.amount = 1e0 where o.id = 1
